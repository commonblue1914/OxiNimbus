// Pins for scripts/check-container-files.mjs: each kind of drift it exists to
// catch must fail it. A checker that passes everything passes the repo too.
//
//   node --test scripts/check-container-files.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import {
    isFullyQualified,
    checkDockerfile,
    composeServices,
    quadletContainer,
    checkComposeAgainstQuadlet
} from './check-container-files.mjs';

test('short and qualified image names', () => {
    assert.equal(isFullyQualified('postgres:18'), false);
    assert.equal(isFullyQualified('apache/tika:4.3.0-full'), false);
    assert.equal(isFullyQualified('docker.io/library/postgres:18'), true);
    assert.equal(isFullyQualified('localhost/oxinimbus:local'), true);
    assert.equal(isFullyQualified('registry.example:5000/x'), true);
});

// The image that shipped before Podman came first: a HEALTHCHECK, which a
// Podman (OCI) build drops with a warning, and short FROM names, which a
// Podman with short-name-mode=enforcing refuses without a terminal.
test('the pre-Podman Dockerfile fails', () => {
    const old = [
        'ARG BUILDER=builder',
        'FROM rust:1.96-alpine3.24 AS base',
        'FROM base AS builder',
        'FROM ${BUILDER} AS app',
        'FROM alpine:3.24.0',
        'HEALTHCHECK --interval=30s \\',
        '    CMD wget -qO- http://localhost:8086/health || exit 1'
    ].join('\n');
    const problems = checkDockerfile(old);
    assert.equal(problems.filter((p) => p.includes('HEALTHCHECK')).length, 1);
    assert.ok(problems.some((p) => p.includes('FROM rust:1.96-alpine3.24')));
    assert.ok(problems.some((p) => p.includes('FROM alpine:3.24.0')));
    // Stage references and build-arg stages are not image names.
    assert.ok(!problems.some((p) => p.includes('FROM base') || p.includes('${BUILDER}')));
});

test('SHELL and ONBUILD fail too; a commented HEALTHCHECK does not', () => {
    const text = 'FROM docker.io/library/alpine:3\nSHELL ["/bin/ash", "-c"]\nONBUILD RUN true\n# HEALTHCHECK none here\n';
    const problems = checkDockerfile(text);
    assert.equal(problems.length, 2);
});

const compose = composeServices(`services:
  postgres:
    image: docker.io/library/postgres:18.2-alpine3.23
  oxicloud:
    image: localhost/oxinimbus:local
    healthcheck:
      test: ["CMD-SHELL", "wget -qO- http://127.0.0.1:8086/ready || exit 1"]
  clamav:
    image: docker.io/clamav/clamav:1.5
    environment:
      CLAMD_CONF_StreamMaxLength: "100M"
volumes:
  pg_data:
`);

const units = () => ({
    'postgres.container': quadletContainer(
        'Image=docker.io/library/postgres:18.2-alpine3.23\nNetwork=oxinimbus.network:alias=postgres\n'
    ),
    'oxinimbus.container': quadletContainer(
        'Image=localhost/oxinimbus:local\nHealthCmd=wget -qO- http://127.0.0.1:8086/ready || exit 1\n'
    ),
    'clamav.container': quadletContainer(
        'Image=docker.io/clamav/clamav:1.5\nNetwork=oxinimbus.network:alias=clamav\nEnvironment=CLAMD_CONF_StreamMaxLength=100M\n'
    )
});

test('matching Compose and Quadlet pass', () => {
    assert.deepEqual(checkComposeAgainstQuadlet(compose, units()), []);
});

test('an image tag bumped in one file only fails', () => {
    const u = units();
    u['postgres.container'] = quadletContainer(
        'Image=docker.io/library/postgres:18.3-alpine3.23\nNetwork=oxinimbus.network:alias=postgres\n'
    );
    const problems = checkComposeAgainstQuadlet(compose, u);
    assert.ok(problems.some((p) => p.includes('18.3') && p.includes('not an image in docker-compose.yml')));
    assert.ok(problems.some((p) => p.includes('postgres') && p.includes('has no Quadlet unit')));
});

test('a host name the settings file would not find fails', () => {
    const u = units();
    u['postgres.container'] = quadletContainer(
        'Image=docker.io/library/postgres:18.2-alpine3.23\nNetwork=oxinimbus.network:alias=db\n'
    );
    assert.ok(checkComposeAgainstQuadlet(compose, u).some((p) => p.includes('"db"')));
});

test('a different health probe or StreamMaxLength fails', () => {
    const u = units();
    u['oxinimbus.container'] = quadletContainer('Image=localhost/oxinimbus:local\nHealthCmd=true\n');
    u['clamav.container'] = quadletContainer(
        'Image=docker.io/clamav/clamav:1.5\nNetwork=oxinimbus.network:alias=clamav\nEnvironment=CLAMD_CONF_StreamMaxLength=25M\n'
    );
    const problems = checkComposeAgainstQuadlet(compose, u);
    assert.ok(problems.some((p) => p.includes('health probe')));
    assert.ok(problems.some((p) => p.includes('StreamMaxLength=25M')));
});

test('a short name in Compose fails', () => {
    const short = composeServices('services:\n  postgres:\n    image: postgres:18.2-alpine3.23\n');
    assert.ok(checkComposeAgainstQuadlet(short, {}).some((p) => p.includes('short name postgres:18.2-alpine3.23')));
});
