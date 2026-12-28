"""The Python side of the AI connector rig (walk.mjs).

    ask.py tools MCP KEY                      the three tools, once per
                                              protocol generation, one line
                                              of JSON each
    ask.py model MCP KEY MODEL_SERVER TEXT    a question to a local model
                                              (OpenAI-style API) that may use
                                              the tools, in a loop
"""

import asyncio
import json
import sys

import httpx2
from mcp import Client
from mcp.client.streamable_http import create_mcp_http_client, streamable_http_client

ROUNDS = 8


def text(result) -> str:
    return "\n".join(block.text for block in result.content if block.type == "text")


async def tools(url: str, key: str) -> None:
    async with create_mcp_http_client(headers={"Authorization": f"Bearer {key}"}) as http:
        for mode in ("auto", "legacy"):
            async with Client(streamable_http_client(url, http_client=http), mode=mode) as nimbus:
                found = await nimbus.call_tool("search", {"query": "heron"})
                file_id = found.structured_content["results"][0]["id"]
                print(
                    json.dumps(
                        {
                            "tools": [t.name for t in (await nimbus.list_tools()).tools],
                            "found": text(found),
                            "read": text(await nimbus.call_tool("fetch", {"id": file_id})),
                        }
                    )
                )


async def model(url: str, key: str, server: str, question: str) -> None:
    async with (
        create_mcp_http_client(headers={"Authorization": f"Bearer {key}"}) as http,
        Client(streamable_http_client(url, http_client=http)) as nimbus,
        httpx2.AsyncClient(timeout=600, trust_env=False) as llm,
    ):
        offered = [
            {
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema,
                },
            }
            for t in (await nimbus.list_tools()).tools
        ]
        messages = [
            {"role": "system", "content": nimbus.instructions or ""},
            {"role": "user", "content": question},
        ]
        for _ in range(ROUNDS):
            reply = await llm.post(
                f"{server}/v1/chat/completions",
                json={"messages": messages, "tools": offered, "temperature": 0},
            )
            message = reply.json()["choices"][0]["message"]
            messages.append(message)
            if not message.get("tool_calls"):
                print("ANSWER:", message["content"])
                return
            for asked in message["tool_calls"]:
                name = asked["function"]["name"]
                arguments = json.loads(asked["function"]["arguments"] or "{}")
                print("CALL", name, json.dumps(arguments))
                result = text(await nimbus.call_tool(name, arguments))
                print("  ->", result[:300].replace("\n", " "))
                messages.append({"role": "tool", "tool_call_id": asked["id"], "content": result})
        print("ANSWER: none within", ROUNDS, "rounds")


if __name__ == "__main__":
    asyncio.run({"tools": tools, "model": model}[sys.argv[1]](*sys.argv[2:]))
