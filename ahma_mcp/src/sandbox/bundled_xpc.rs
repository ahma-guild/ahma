//! An XPC service bundled in a framework, unreachable from inside any sandbox (SPEC R6.2.16).
//!
//! A program can ship helper services inside its frameworks (`Foo.framework/XPCServices/`).
//! A process that loads such a framework normally reaches the service by name. macOS does not
//! make it available to a sandboxed process, whatever the profile allows. Measured on macOS 27
//! with a probe that loads Xcode's `DVTKeychainService.framework` and messages
//! `com.apple.dt.Xcode.KeychainService`: unsandboxed, the service starts; under `sandbox-exec`,
//! even with `(allow default)`, the lookup finds nothing (`Connection invalid`). The service runs
//! outside the caller's sandbox, with its own rights (this one holds the keychain), so this is
//! macOS keeping a sandboxed process from starting one.
//!
//! The kernel refuses nothing and records nothing: the lookup simply fails as if the service did
//! not exist, `lookup with error 3`, where a sandbox refusal is error 159. Field case,
//! 2026-12-17: `xcodebuild -allowProvisioningUpdates` for an iPhone failed with "missing
//! Xcode-Username" and `NSCocoaErrorDomain 4099 "The connection to service named
//! com.apple.dt.Xcode.KeychainService was invalidated: Connection init failed at lookup with
//! error 3 - No such process."`, and ahma said nothing about why. The output line is the only
//! evidence, as for a refused Mach registration (`super::mach`): a program that prints it falsely
//! gains nothing but a question to the human, who sees the command.

/// What NSXPCConnection says before the service's name.
const NAMED: &str = "connection to service named ";

/// The lookup failure that means "no such service here". A sandbox refusal is error 159.
const NOT_FOUND: &str = "lookup with error 3 ";

/// The XPC service a lookup could not find, from the command's output: a line with
/// `connection to service named <service> was invalidated: Connection init failed at lookup
/// with error 3 - No such process`. Any other lookup error is none.
pub fn unreachable_service(stderr: &str, stdout: &str) -> Option<String> {
    stderr
        .lines()
        .chain(stdout.lines())
        .find_map(unreachable_service_on_line)
}

fn unreachable_service_on_line(line: &str) -> Option<String> {
    let (_, rest) = line.split_once(NAMED)?;
    let name = rest.split_whitespace().next()?;
    let (_, after_name) = rest.split_once(name)?;
    let plausible = name.len() <= 255
        && name.contains('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    // The failure must be this service's own, on the same line.
    (plausible && after_name.contains(NOT_FOUND)).then(|| name.to_string())
}

/// What the service is, in the words its user knows it by, when the name says so.
fn known_service(service: &str) -> Option<&'static str> {
    (service == "com.apple.dt.Xcode.KeychainService").then_some("Xcode's developer-account service")
}

/// The first line of the [`super::SandboxError::Unfixable`] it becomes. The hook quotes the
/// `Blocked: ` line in the escape dialog (SPEC R-ESCAPE.1).
pub fn blocked_line(service: &str) -> String {
    let what = known_service(service)
        .map(|name| format!("{name} (`{service}`)"))
        .unwrap_or_else(|| format!("the XPC service `{service}`"));
    format!(
        "Blocked: {what} can't be reached from inside any sandbox: macOS does not start a \
         service bundled in a program's framework for a sandboxed caller."
    )
}

/// The explanation that follows [`blocked_line`]: why no grant helps, what to do instead of
/// handing the human a script, and, for a service ahma knows, what still works inside.
pub fn remediation(service: &str) -> String {
    let mut text = format!(
        "{}\n\nNo grant or setting changes this: the sandbox refused nothing (macOS reports the \
         service as missing, `lookup with error 3`), so no rule can let it through. Do not hand \
         the human a script or a `!` line: run this exact command again and, in Claude Code, \
         ahma asks the human once whether to run it outside the sandbox.",
        blocked_line(service)
    );
    if service == "com.apple.dt.Xcode.KeychainService" {
        text.push_str(
            "\n\nXcode needs this service only for the developer account: \
             `-allowProvisioningUpdates`, creating or renewing a provisioning profile, or \
             registering a device. A device build whose provisioning profile is installed and \
             valid signs inside the sandbox, and `xcrun devicectl` installs and launches it \
             there, so drop `-allowProvisioningUpdates` once the profile exists.",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The error xcodebuild logged in the field case, verbatim.
    const XCODE: &str = "\
DVTDeveloperAccountManager: Failed to load credentials for 1C0FFEE0-0000-4000-8000-000000000000: Error Domain=DVTDeveloperAccountCredentialsError Code=0 \"Invalid credentials in keychain for 1C0FFEE0-0000-4000-8000-000000000000, missing Xcode-Username\" UserInfo={NSLocalizedDescription=Invalid credentials in keychain for 1C0FFEE0-0000-4000-8000-000000000000, missing Xcode-Username, NSUnderlyingError=0x6000 {Error Domain=NSCocoaErrorDomain Code=4099 \"The connection to service named com.apple.dt.Xcode.KeychainService was invalidated: Connection init failed at lookup with error 3 - No such process.\" UserInfo={NSDebugDescription=The connection to service named com.apple.dt.Xcode.KeychainService was invalidated: Connection init failed at lookup with error 3 - No such process.}}}";

    #[test]
    fn xcodes_unreachable_account_service_is_recognised() {
        assert_eq!(
            unreachable_service(XCODE, "").as_deref(),
            Some("com.apple.dt.Xcode.KeychainService")
        );
        assert_eq!(
            unreachable_service("", XCODE).as_deref(),
            Some("com.apple.dt.Xcode.KeychainService")
        );
    }

    #[test]
    fn a_refused_or_other_failed_lookup_is_none() {
        for text in [
            // A sandbox refusal is error 159: a rule can change that, so it is not this.
            "The connection to service named com.example.svc was invalidated: Connection init failed at lookup with error 159 - Sandbox restriction.",
            "The connection to service named com.example.svc was interrupted.",
            "Connection init failed at lookup with error 3 - No such process.",
            "The connection to service named  was invalidated: Connection init failed at lookup with error 3 - No such process.",
            "The connection to service named $(rm -rf ~) was invalidated: Connection init failed at lookup with error 3 - No such process.",
        ] {
            assert_eq!(unreachable_service(text, ""), None, "{text}");
        }
    }

    #[test]
    fn a_generic_service_is_named_without_xcodes_advice() {
        let line = "The connection to service named com.example.Helper was invalidated: \
                    Connection init failed at lookup with error 3 - No such process.";
        let service = unreachable_service(line, "").expect("an unreachable service");
        let text = remediation(&service);
        assert!(
            text.starts_with(
                "Blocked: the XPC service `com.example.Helper` can't be reached from inside any \
                 sandbox"
            ),
            "{text}"
        );
        assert!(text.contains("run this exact command again"), "{text}");
        assert!(!text.contains("provisioning"), "{text}");
    }

    #[test]
    fn xcodes_text_says_what_still_works_inside() {
        let text = remediation("com.apple.dt.Xcode.KeychainService");
        assert!(
            text.starts_with("Blocked: Xcode's developer-account service"),
            "{text}"
        );
        assert!(text.contains("No grant or setting changes this"), "{text}");
        assert!(text.contains("-allowProvisioningUpdates"), "{text}");
        assert!(text.contains("xcrun devicectl"), "{text}");
    }
}
