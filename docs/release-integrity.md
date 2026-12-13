# Release integrity and signing

Releases are checked with SHA-256 checksums but aren't code-signed:

| Platform | Status |
| --- | --- |
| Windows | The PE executable and ZIP are not Authenticode-signed. |
| macOS | The Mach-O executable is not Developer ID-signed, hardened-runtime signed, notarized, or stapled. |
| Linux | The ELF executable and archive have no GPG, minisign, or Sigstore signature. |

Release tags are unsigned. GitHub Actions automatically
builds each archive from its version tag and publishes a separate SHA-256 file;
the installers download both, reject a mismatch, and install by atomic
replacement. Because the checksum and archive share the same unsigned release
channel, this detects corruption but is not independent proof of publisher
identity.

Signing would need private signing credentials, which the project doesn't
use yet.
