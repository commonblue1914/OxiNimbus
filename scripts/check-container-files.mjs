#!/usr/bin/env node
// check-container-files.mjs — keep the container files Podman-first.
//
// OxiNimbus is built and run with Podman first and Docker second
// (docs/architecture/containers.md). This fails (exit 1) when:
//
//   1. the Dockerfile uses an instruction the OCI image format does not carry
//      (HEALTHCHECK, SHELL, ONBUILD): Podman drops it with a warning, so a
//      Podman-built and a Docker-built image would differ;
//   2. an image name is not fully qualified (`postgres:18` instead of
//      `docker.io/library/postgres:18`): Podman refuses an ambiguous short
//      name when it cannot prompt, as under `podman compose up -d` or systemd;
//   3. docker-compose.yml and the Quadlet units in deploy/podman/ disagree on
//      an image, on the host name a container answers to, on the health probe,
//      on ClamAV's StreamMaxLength or on what the Office editors are started
//      with. One settings file serves both, so a drift there breaks
//      whichever was not updated.
//
//   node scripts/check-container-files.mjs
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, dirname, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

// Settings of an add-on that OxiNimbus depends on.
const SHARED_ENV = /^(CLAMD_CONF_|aliasgroup|WOPI_ENABLED$|IP_FILTER_RULES$|ALLOW_PRIVATE_IP_ADDRESS$)/;

// `a "b c" d` -> [a, b c, d], as systemd and a shell read it.
function words(value) {
    return [...value.matchAll(/"([^"]*)"|(\S+)/g)].map((m) => m[1] ?? m[2]);
}

// A reference is fully qualified when its first path component names a
// registry: it contains a dot or a port, or is `localhost`.
export function isFullyQualified(ref) {
    const first = ref.split('/')[0];
    return ref.includes('/') && (first.includes('.') || first.includes(':') || first === 'localhost');
}

// Dockerfile instructions, one per logical line (continuations joined),
// comments and blank lines dropped.
export function dockerfileInstructions(text) {
    const out = [];
    let cur = '';
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!cur && (line === '' || line.startsWith('#'))) continue;
        cur += (cur ? ' ' : '') + line.replace(/\\$/, '').trim();
        if (!line.endsWith('\\')) {
            out.push(cur);
            cur = '';
        }
    }
    if (cur) out.push(cur);
    return out;
}

export function checkDockerfile(text) {
    const problems = [];
    const stages = new Set();
    for (const ins of dockerfileInstructions(text)) {
        const [keyword, ...rest] = ins.split(/\s+/);
        const kw = keyword.toUpperCase();
        if (['HEALTHCHECK', 'SHELL', 'ONBUILD'].includes(kw)) {
            problems.push(`Dockerfile: ${kw} is not part of the OCI image format (Podman drops it); declare it where the container runs`);
        }
        if (kw === 'FROM') {
            const args = rest.filter((a) => !a.startsWith('--'));
            const ref = args[0];
            const asIdx = args.findIndex((a) => a.toUpperCase() === 'AS');
            if (asIdx > 0) stages.add(args[asIdx + 1]);
            const isStage = stages.has(ref) && !(asIdx > 0 && args[asIdx + 1] === ref);
            if (!isStage && !ref.startsWith('$') && !isFullyQualified(ref)) {
                problems.push(`Dockerfile: FROM ${ref} is a short name; write it in full (docker.io/library/…)`);
            }
        }
    }
    return problems;
}

// Minimal Compose reader: the top-level `services:` map, each service's
// `image:`, healthcheck `test:` line, `environment:` entries, one-line
// `entrypoint:` and `command:` list, with `${NAME:-default}` read as the default. Good enough
// for this repository's own files; it is not a YAML parser.
export function composeServices(text) {
    const services = {};
    let inServices = false;
    let current = null;
    let section = null;
    for (const raw of text.split(/\r?\n/)) {
        if (/^\s*#/.test(raw) || raw.trim() === '') continue;
        const indent = raw.length - raw.trimStart().length;
        const line = raw.trim();
        if (indent === 0) {
            inServices = line === 'services:';
            current = null;
            continue;
        }
        if (!inServices) continue;
        if (indent === 2 && line.endsWith(':')) {
            current = line.slice(0, -1);
            services[current] = { image: null, healthTest: '', env: {}, command: [] };
            section = null;
            continue;
        }
        if (!current) continue;
        if (indent === 4) {
            section = line.split(':')[0];
            const m = line.match(/^image:\s*(\S+)/);
            if (m) services[current].image = m[1];
            const e = line.match(/^entrypoint:\s*\[(.*)\]$/);
            if (e) services[current].command.push(...words(e[1].replaceAll(',', ' ')));
            continue;
        }
        if (section === 'healthcheck' && line.startsWith('test:')) services[current].healthTest = line;
        if (section === 'command' && line.startsWith('- ')) {
            const [word] = words(line.slice(2));
            services[current].command.push(word.replace(/\$\{\w+:-([^}]*)\}/g, '$1'));
        }
        if (section === 'environment') {
            const m = line.match(/^-?\s*"?([A-Za-z0-9_]+)"?\s*[:=]\s*"?([^"]*)"?$/);
            if (m) services[current].env[m[1]] = m[2];
        }
    }
    return services;
}

// Quadlet `.container` keys we compare (first value wins, `Environment=`
// entries are collected).
export function quadletContainer(text) {
    const unit = { image: null, aliases: [], healthCmd: '', env: {}, command: [] };
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (line.startsWith('#') || !line.includes('=')) continue;
        const key = line.slice(0, line.indexOf('='));
        const value = line.slice(line.indexOf('=') + 1);
        if (key === 'Image' && !unit.image) unit.image = value;
        if (key === 'Network') {
            for (const m of value.matchAll(/alias=([^,\s]+)/g)) unit.aliases.push(m[1]);
        }
        if (key === 'HealthCmd') unit.healthCmd = value;
        // Quadlet has a key for it only from Podman 5.
        const entry = key === 'PodmanArgs' && value.match(/--entrypoint=(\S+)/);
        if (entry) unit.command.unshift(entry[1]);
        if (key === 'Exec') unit.command.push(...words(value));
        if (key === 'Environment') {
            for (const pair of words(value)) {
                const i = pair.indexOf('=');
                if (i > 0) unit.env[pair.slice(0, i)] = pair.slice(i + 1);
            }
        }
    }
    return unit;
}

// compose: { name: service }, quadlets: { file: unit }
export function checkComposeAgainstQuadlet(compose, quadlets) {
    const problems = [];
    for (const [name, svc] of Object.entries(compose)) {
        if (svc.image && !isFullyQualified(svc.image)) {
            problems.push(`docker-compose.yml: service ${name} uses the short name ${svc.image}`);
        }
    }
    for (const [file, unit] of Object.entries(quadlets)) {
        if (!unit.image) continue;
        if (!isFullyQualified(unit.image)) problems.push(`${file}: Image=${unit.image} is a short name`);
        const matches = Object.entries(compose).filter(([, s]) => s.image === unit.image);
        if (matches.length === 0) {
            problems.push(`${file}: Image=${unit.image} is not an image in docker-compose.yml`);
            continue;
        }
        const [svcName, svc] = matches[0];
        for (const alias of unit.aliases) {
            if (!compose[alias] || compose[alias].image !== unit.image) {
                problems.push(`${file}: answers to "${alias}", but docker-compose.yml's ${alias} service does not run ${unit.image}`);
            }
        }
        if (svc.healthTest.includes('/ready') !== unit.healthCmd.includes('/ready')) {
            problems.push(`${file}: health probe differs from docker-compose.yml's ${svcName} service (both should probe /ready, or neither)`);
        }
        for (const [k, v] of Object.entries(unit.env)) {
            if (SHARED_ENV.test(k) && svc.env[k] !== v) {
                problems.push(`${file}: ${k}=${v}, but docker-compose.yml's ${svcName} service has ${svc.env[k] ?? 'none'}`);
            }
        }
        // An optional setting that is empty leaves a space behind.
        const [ours, theirs] = [unit.command, svc.command].map((c) => c.join(' ').replace(/ +/g, ' '));
        if (ours !== theirs) {
            problems.push(`${file}: started with "${ours}", but docker-compose.yml's ${svcName} service with "${theirs}"`);
        }
    }
    for (const [name, svc] of Object.entries(compose)) {
        if (svc.image && !Object.values(quadlets).some((u) => u.image === svc.image)) {
            problems.push(`docker-compose.yml: ${name} (${svc.image}) has no Quadlet unit in deploy/podman/`);
        }
    }
    return problems;
}

function walk(dir) {
    return readdirSync(dir).flatMap((n) => {
        const p = join(dir, n);
        return statSync(p).isDirectory() ? walk(p) : [p];
    });
}

function main() {
    const repo = join(dirname(fileURLToPath(import.meta.url)), '..');
    const read = (p) => readFileSync(join(repo, p), 'utf8');
    const problems = [...checkDockerfile(read('Dockerfile'))];

    const quadlets = {};
    for (const p of walk(join(repo, 'deploy/podman')).filter((p) => p.endsWith('.container'))) {
        quadlets[relative(repo, p)] = quadletContainer(readFileSync(p, 'utf8'));
    }
    problems.push(...checkComposeAgainstQuadlet(composeServices(read('docker-compose.yml')), quadlets));

    // The dev-only WOPI file has no Quadlet twin; its images still need full names.
    for (const [name, svc] of Object.entries(composeServices(read('docker-compose.wopi.yml')))) {
        if (svc.image && !isFullyQualified(svc.image)) {
            problems.push(`docker-compose.wopi.yml: service ${name} uses the short name ${svc.image}`);
        }
    }

    if (problems.length) {
        console.error('✗ container files are not Podman-first (docs/architecture/containers.md):');
        for (const p of problems) console.error(`  - ${p}`);
        process.exit(1);
    }
    console.log(`✓ container files: OCI-only Dockerfile, full image names, Compose and ${Object.keys(quadlets).length} Quadlet units agree`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
