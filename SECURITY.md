# Security Policy

## Supported Versions

| Version | Supported          |
| ------- | ------------------ |
| 0.3.x   | :white_check_mark: |
| < 0.3   | :x:                |

## Reporting a Vulnerability

Please report security vulnerabilities via [GitHub Security Advisories](https://github.com/runningman84/prosafe_exporter/security/advisories/new).

Do **not** open public issues for security vulnerabilities.

We will acknowledge receipt within 48 hours and provide a status update within 7 days.

## Security Considerations

### Network Exposure

- The exporter binds to `0.0.0.0:9493` by default (HTTP) and `0.0.0.0:63321` (UDP for NSDP replies)
- Use `--web.listen-address` to restrict the HTTP listener (e.g., `127.0.0.1:9493`)
- In Kubernetes, the provided manifests use `NodePort` for UDP 63321 - ensure your cluster network policies restrict access

### Capabilities

- The exporter requires `CAP_NET_RAW` to bind sockets to specific network interfaces (`SO_BINDTODEVICE`)
- Docker: `--cap-add=NET_RAW`
- Bare metal: `sudo setcap cap_net_raw+ep /path/to/prosafe_exporter`
- The exporter checks for this capability at startup and exits with a clear error if missing

### Container Security

- The Dockerfile uses a multi-stage build with a non-root user (`prosafe`)
- The final image is based on Alpine with minimal attack surface
- No shell, no package manager in the runtime image

### NSDP Protocol

- NSDP is a UDP-based protocol with no authentication
- Switches must be configured in "Web browser and Plus Utility" management mode
- Ensure switches are on a trusted management network
- The exporter does not implement any NSDP encryption or authentication

## Security Updates

Security fixes will be released as patch versions (e.g., 0.3.1) and announced via GitHub Security Advisories.

## SBOM and Vulnerability Scanning

Each release includes:
- SBOMs in SPDX and CycloneDX formats (generated with Syft)
- Vulnerability scan reports (generated with Grype)
- Available as release assets on GitHub

To download:
```bash
gh release download v0.3.0 --pattern 'sbom-*.json'
gh release download v0.3.0 --pattern 'vulnerability-report*'
```