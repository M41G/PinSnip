# Security policy

## Supported versions

Only the [latest release](https://github.com/M41G/PinSnip/releases/latest) gets fixes.

## Reporting a vulnerability

Please do not post the details in a public issue.

Report it privately instead: open the repository's **Security** tab and click **Report a vulnerability**, or go straight to [this form](https://github.com/M41G/PinSnip/security/advisories/new).

If that form is not available, open an issue that only says you have a security report, without the details, and I will get in touch.

It helps to include:

- the PinSnip version and your Windows version
- the steps to make it happen
- what you think someone could do with it

PinSnip is a one-person hobby project. I will answer as soon as I can.

## Good to know

- PinSnip never connects to the internet.
- Snips live only in memory. Nothing is written to disk.
- The only thing it saves is your hotkey, under `HKEY_CURRENT_USER\Software\PinSnip` in the registry.
- The exe is not code-signed. Each release lists the SHA-256 of `PinSnip.exe`, so you can check your download.
