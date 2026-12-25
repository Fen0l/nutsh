//! The recorder's masking rules. Every case here is one a recording actually produced:
//! a fixture is the one artefact of a lab session that ends up in the repository, so a rule
//! that misses a field ships the real value.

use serde_json::{Value, json};
use xtask::record::{
    Known, Recording, leaks, mask_across, mask_corpus, pending, redact, scrub, unmasked,
};

/// The value a key ends up with, by dotted path, for readable assertions.
fn at<'a>(v: &'a Value, path: &str) -> &'a Value {
    let mut cur = v;
    for step in path.split('.') {
        cur = match step.parse::<usize>() {
            Ok(i) => &cur[i],
            Err(_) => &cur[step],
        };
    }
    cur
}

fn s<'a>(v: &'a Value, path: &str) -> &'a str {
    at(v, path)
        .as_str()
        .unwrap_or_else(|| panic!("{path} is not a string: {}", at(v, path)))
}

#[test]
fn what_somebody_wrote_about_a_template_version_is_hashed() {
    // Free text beside `description`, under a key no suffix rule reaches.
    let out = redact(json!({
        "templateVersionSpec": { "versionDescription": "Golden image for the example team" },
    }));
    let shown = s(&out, "templateVersionSpec.versionDescription");
    let hash = shown
        .strip_prefix("versionDescription-")
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(hash.len(), 8, "{shown}");
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{shown}");
}

#[test]
fn a_serial_is_hashed_wherever_it_is_named() {
    // `serialId` is the v4 spelling, and an ends-with rule saw only `nodeSerial`. The
    // values are invented: a test that pins a real serial leaks it exactly as a fixture does.
    let out = redact(json!({
        "nodeSerial": "EXAMPLENODE0001",
        "blockSerial": "EXAMPLEBLOCK001",
        "serialId": "EXAMPLEDRIVE001",
        "disk": [{ "serialId": "EXAMPLEDRIVE0000002" }],
        "disks": [{ "backingInfo": { "serialId": "NFS_1_0_000_00000000" } }],
    }));
    for (path, key) in [
        ("nodeSerial", "nodeSerial"),
        ("blockSerial", "blockSerial"),
        ("serialId", "serialId"),
        ("disk.0.serialId", "serialId"),
        ("disks.0.backingInfo.serialId", "serialId"),
    ] {
        let got = s(&out, path);
        assert!(
            got.starts_with(&format!("{key}-")) && got.len() == key.len() + 9,
            "{path} kept {got}"
        );
    }
}

#[test]
fn a_serial_goes_with_the_path_that_repeats_it() {
    // `Host.disk[]` spells the drive serial twice: once as `serialId`, once inside the
    // mount path. Hashing one and leaving the other committed the serial anyway.
    let out = redact(json!({
        "disk": [{
            "serialId": "EXAMPLEDRIVE001",
            "mountPath": "/home/nutanix/data/stargate-storage/disks/EXAMPLEDRIVE001",
        }],
    }));
    let hashed = s(&out, "disk.0.serialId");
    assert_eq!(
        s(&out, "disk.0.mountPath"),
        format!("/home/nutanix/data/stargate-storage/disks/{hashed}"),
        "the path keeps its shape and loses the serial",
    );
}

#[test]
fn an_alert_parameter_and_the_title_rendered_from_it_go_together() {
    // The bag is untyped: its key promises nothing and a recorded one holds gateway and
    // load-balancer names. The title is that bag rendered, so it carries them too.
    let out = redact(json!({
        "title": "Load Balancer Session example-lb-session Targets Are Unhealthy",
        "message": "Not all targets of load balancer session: {name} are healthy.",
        "parameters": [
            { "paramName": "load_balancer_session_name",
              "paramValue": { "$objectType": "monitoring.v4.common.StringValue",
                              "stringValue": "example-lb-session" } },
            { "paramValue": { "stringValue": "b53947bf-b6c7-459b-bed6-2c5a9317a21a" } },
            { "paramValue": { "intValue": 2 } },
        ],
    }));
    let hashed = s(&out, "parameters.0.paramValue.stringValue");
    assert!(hashed.starts_with("stringValue-"), "the bag kept {hashed}");
    assert_eq!(
        s(&out, "title"),
        format!("Load Balancer Session {hashed} Targets Are Unhealthy"),
    );
    assert_eq!(
        s(&out, "parameters.1.paramValue.stringValue"),
        "b53947bf-b6c7-459b-bed6-2c5a9317a21a",
        "a uuid in the bag is an extId: references stay resolvable",
    );
    assert_eq!(at(&out, "parameters.2.paramValue.intValue"), &json!(2));
    assert_eq!(
        s(&out, "parameters.0.paramValue.$objectType"),
        "monitoring.v4.common.StringValue",
        "a $-prefixed key carries schema identity",
    );
    assert!(
        s(&out, "message").contains("{name}"),
        "a template is not prose"
    );
}

#[test]
fn a_search_domain_list_is_hashed_like_a_single_one() {
    // `searchDomains`, `nameServers`, `learnedIpAddresses`: the API pluralises, and a
    // suffix rule that knows only the singular let the customer's DNS domains through.
    let out = redact(json!({
        "dhcpOptions": {
            "searchDomains": ["lab.example.com", "lab.example.test"],
            "domainNameServers": [{ "ipv4": { "value": "10.0.0.9" } }],
        },
    }));
    for i in 0..2 {
        let got = s(&out, &format!("dhcpOptions.searchDomains.{i}"));
        assert!(got.starts_with("searchDomains-"), "kept {got}");
    }
    assert_eq!(
        s(&out, "dhcpOptions.domainNameServers.0.ipv4.value"),
        "198.51.100.212",
        "an address under an identity key is masked, not hashed: the shape survives",
    );
}

#[test]
fn a_name_inside_a_wrapper_is_still_a_name() {
    let out = redact(json!({ "ownedBy": { "name": "admin", "extId": "0-0" } }));
    assert!(s(&out, "ownedBy.name").starts_with("name-"));
    assert_eq!(s(&out, "ownedBy.extId"), "0-0");
}

#[test]
fn masking_is_idempotent() {
    // What makes `cargo xtask scrub` a small diff: a tightened rule rewrites what it newly
    // catches and nothing else. Every masked shape has to survive a second pass unchanged.
    let once = redact(json!({
        "hostName": "pc.lab.example",
        "serialId": "EXAMPLEDRIVE001",
        "mountPath": "/home/nutanix/data/stargate-storage/disks/EXAMPLEDRIVE001",
        "title": "Disk space usage high on 10.0.0.8 and 10.0.0.9",
        "ipAddress": { "value": "10.0.0.8" },
        "macAddress": "50:6b:8d:6e:2f:9c",
        "guestCustomization": { "config": { "sysprep": "…" } },
        "password": "hunter2",
        "emailId": "someone@corp.example.com",
        "parameters": [{ "paramValue": { "stringValue": "example-bgp-gw" } }],
        "version": "6.5.3.5",
    }));
    let twice = redact(once.clone());
    assert_eq!(once, twice, "a second pass must be a no-op");
    assert_eq!(
        s(&once, "version"),
        "6.5.3.5",
        "a version is not an address"
    );
    assert_eq!(s(&once, "macAddress"), "00:00:5e:00:53:01");
    assert!(s(&once, "ipAddress.value").starts_with("203.0.113."));
    assert_eq!(s(&once, "password"), "[redacted]");
    assert_eq!(s(&once, "guestCustomization"), "[redacted]");
    assert!(leaks(&once, "").is_empty(), "{:?}", leaks(&once, ""));
}

#[test]
fn a_short_value_is_hashed_but_never_substituted() {
    // `/home` and `7.6` are hashed in the bag like everything else, but substituting them
    // into every string that happens to contain them would corrupt paths and timestamps.
    let out = redact(json!({
        "parameters": [
            { "paramValue": { "stringValue": "/home" } },
            { "paramValue": { "stringValue": "7.6" } },
        ],
        "title": "Disk space usage high for /home",
        "completedTime": "2026-09-05T15:20:07.612345Z",
    }));
    assert_eq!(s(&out, "title"), "Disk space usage high for /home");
    assert_eq!(s(&out, "completedTime"), "2026-09-05T15:20:07.612345Z");
    assert!(s(&out, "parameters.0.paramValue.stringValue").starts_with("stringValue-"));
}

#[test]
fn a_serial_named_key_that_holds_no_string_keeps_its_shape() {
    // The contains rule widens what `serial` matches; nothing but a string is hashed.
    let out = redact(json!({
        "serialPorts": [],
        "isCommunicationActiveOverSerialPort": true,
        "serialPortCount": 2,
    }));
    assert_eq!(
        out,
        json!({
            "serialPorts": [],
            "isCommunicationActiveOverSerialPort": true,
            "serialPortCount": 2,
        }),
    );
}

#[test]
fn every_secret_shape_is_still_redacted() {
    let out = redact(json!({
        "password": "hunter2",
        "passphrase": "correct horse",
        "apiKey": "AKIAEXAMPLE",
        "secretAccessKey": "wJalrEXAMPLEKEY",
        "credentials": [{ "username": "svc", "password": "hunter2" }, "opaque-blob"],
        "guestCustomization": { "config": { "sysprep": { "unattendXml": "<xml/>" } } },
        "cloudInitScript": "I2Nsb3VkLWNvbmZpZwo=",
        "userDataScript": "#!/bin/sh",
        "sysprepScript": "<unattend/>",
        "customizationScript": "#!/bin/sh",
        "config": { "authorizedPublicKeyList": [
            { "name": "ops", "key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample ops@lab" },
        ] },
    }));
    for path in [
        "password",
        "passphrase",
        "apiKey",
        "secretAccessKey",
        "guestCustomization",
        "cloudInitScript",
        "userDataScript",
        "sysprepScript",
        "customizationScript",
        "config.authorizedPublicKeyList.0.key",
    ] {
        assert_eq!(s(&out, path), "[redacted]", "{path} survived");
    }
    // A list under a secret key keeps its shape: bare strings are the secret, objects are
    // walked so each of their own keys is judged.
    assert_eq!(s(&out, "credentials.1"), "[redacted]");
    assert_eq!(s(&out, "credentials.0.password"), "[redacted]");
    assert!(s(&out, "credentials.0.username").starts_with("username-"));
}

#[test]
fn a_marker_never_matches_inside_an_unrelated_word() {
    // `description` contains `script`. As a contains marker it blanked every description in
    // the corpus - data loss, not masking - and the other four names describe a secret
    // rather than holding one.
    let out = redact(json!({
        "operationDescription": "Deleting recovery point for VM name-1a2b3c4d",
        "hostDescription": "rack 4, top of unit",
        "entityDescription": "nightly backup",
        "stepDescription": "quiesce",
        "versionDescription": "el9-release",
        "subscriptionId": "sub-0001",
        "shouldEnableScriptExec": true,
        "claimTokenExtId": "b53947bf-b6c7-459b-bed6-2c5a9317a21a",
        "accessKeyName": "backup-svc",
        "apiCredentialStatus": "ACTIVE",
        "credentialIssuer": "prism-central",
        "authorizationPolicyType": "PREDEFINED_READ_ONLY",
    }));
    for path in [
        "operationDescription",
        "hostDescription",
        "entityDescription",
        "stepDescription",
        "versionDescription",
        "subscriptionId",
        "claimTokenExtId",
        "apiCredentialStatus",
        "authorizationPolicyType",
    ] {
        assert_ne!(s(&out, path), "[redacted]", "{path} was blanked");
    }
    assert_eq!(
        s(&out, "operationDescription"),
        "Deleting recovery point for VM name-1a2b3c4d",
        "task prose stays readable; a name inside it is repaired by the substitution pass",
    );
    assert_eq!(at(&out, "shouldEnableScriptExec"), &json!(true));
    // Kept, but still judged: a name is hashed, an issuer is prose.
    assert!(s(&out, "accessKeyName").starts_with("accessKeyName-"));
    assert_eq!(s(&out, "credentialIssuer"), "prism-central");
}

#[test]
fn a_uuid_with_a_node_suffix_is_not_an_ipv6_address() {
    // `Disk.serviceVMId` is `<cluster uuid>::<node id>`, and its tail `c1da::9` parses as an
    // IPv6 address: the scan refused every disk fixture the recording recorded until it learned
    // that a match welded to the hex around it is a fragment of an identifier.
    let disk = json!([{
        "extId": "0323d129-73e1-42ad-b2af-a8d5928ac2c2",
        "serviceVMId": "000623f4-7174-ae2a-0000-00000001c1da::9",
    }]);
    assert!(leaks(&disk, "").is_empty(), "{:?}", leaks(&disk, ""));
    // An address written on its own is still refused.
    let real = json!({ "ipv6": "fd00::5" });
    assert_eq!(leaks(&real, ""), vec!["ipv6: ipv6 fd00::5".to_string()]);
}

#[test]
fn a_category_names_whoever_made_it() {
    // `VmRecoveryPoint.vmCategories` is a list of `key/value` strings, and a recorded one
    // holds the owner's own name on both sides of the slash. Both halves are hashed: a category key
    // names its owner as readily as its value does.
    let out = redact(json!({
        "vmCategories": ["Owner/Production", "KubernetesClusterName/mgmt-prod"],
        "categoryExtIds": ["b33b5038-33ed-36cc-a7de-f0b6e5e861d1"],
    }));
    for i in 0..2 {
        assert!(
            s(&out, &format!("vmCategories.{i}")).starts_with("vmCategories-"),
            "{}",
            s(&out, &format!("vmCategories.{i}")),
        );
    }
    // A category named by its uuid is a reference, and references stay resolvable.
    assert_eq!(
        s(&out, "categoryExtIds.0"),
        "b33b5038-33ed-36cc-a7de-f0b6e5e861d1"
    );
}

/// `<key>-` and eight hex digits, and nothing else.
fn is_hashed_as(key: &str, got: &str) -> bool {
    got.strip_prefix(key)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|hex| hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[test]
fn a_device_id_is_hashed_whole_whatever_it_looks_like() {
    // The lifecycle inventory fills `deviceId` with a drive serial, a cluster's name or a
    // MAC, and no one shape covers the serials of every vendor: a rule that knows what a
    // serial looks like lets through the one that looks like something else.
    let shapes = [
        "EXAMPLEDRIVE0001",
        "EX4MPL3A",
        "EXAMPLE-0001-A",
        "000012345678",
        "exampledrive",
        "example-cluster",
        "EX",
        "[\"EXAMPLEDRIVE0001\"]",
        "[]",
    ];
    for shape in shapes {
        let out = redact(json!({ "deviceId": shape, "entityModel": "EXAMPLEMODEL24" }));
        assert!(
            is_hashed_as("deviceId", s(&out, "deviceId")),
            "{shape} kept"
        );
        assert_eq!(s(&out, "entityModel"), "EXAMPLEMODEL24");
        assert_eq!(redact(out.clone()), out, "idempotent");
    }
    // A NIC's is a MAC, and an address keeps its shape; a PCIe device's is a number.
    let out = redact(json!([
        { "deviceId": "50:6b:8d:6e:2f:9c" },
        { "deviceId": "00:00:5e:00:53:01" },
        { "deviceId": 4347 },
    ]));
    assert_eq!(s(&out, "0.deviceId"), "00:00:5e:00:53:01");
    assert_eq!(s(&out, "1.deviceId"), "00:00:5e:00:53:01");
    assert_eq!(out[2]["deviceId"], 4347);
}

#[test]
fn the_pair_that_names_the_device_carries_its_serial() {
    // `entityDetails` spells the serial again as the `value` half of a name/value pair. The
    // name half says which pair, and a recording already scrubbed holds that name hashed.
    let out = redact(json!({
        "deviceId": "EX4MPL3A",
        "entityDetails": [
            { "name": "unique_device_id", "value": "EX4MPL3A" },
            { "name": "total_disk_count", "value": "6" },
            { "name": "part_number", "value": "Example AOC-EXAMPLE1234-XY" },
        ],
    }));
    assert!(is_hashed_as("value", s(&out, "entityDetails.0.value")));
    assert_eq!(
        s(&out, "deviceId")["deviceId-".len()..],
        s(&out, "entityDetails.0.value")["value-".len()..],
        "one serial, one hash, whichever key it sat under",
    );
    assert_eq!(s(&out, "entityDetails.1.value"), "6");
    assert_eq!(
        s(&out, "entityDetails.2.value"),
        "Example AOC-EXAMPLE1234-XY",
        "a run welded to a dash is a fragment of a part number",
    );
    assert!(!out.to_string().contains("EX4MPL3A"));
    assert_eq!(redact(out.clone()), out, "idempotent");

    // The name as an earlier run left it: only its hash says which pair this is.
    let name = s(&out, "entityDetails.0.name").to_string();
    assert!(is_hashed_as("name", &name), "{name}");
    let later = redact(json!({ "entityDetails": [{ "name": name, "value": "ex4mpl3b" }] }));
    assert!(is_hashed_as("value", s(&later, "entityDetails.0.value")));
}

#[test]
fn a_serial_under_a_key_that_promises_nothing_is_hashed_by_its_shape() {
    // The `value` half of any other pair holds whatever the product put there, so only what
    // looks like a serial goes: capitals and digits, both, ten or more, standing alone.
    let out = redact(json!({
        "entityModel": "EXAMPLEMODEL24",
        "details": [
            { "name": "slot", "value": "EXAMPLEDRIVE0001" },
            { "name": "state", "value": "UNCONFIGURED" },
            { "name": "since", "value": "20260810T120000Z" },
            { "name": "size", "value": "1099511627776B" },
            { "name": "cache", "defaultValue": "2048MIB" },
            { "name": "part", "value": "Example AOC-EXAMPLE1234-XY" },
            { "name": "count", "value": "6" },
        ],
    }));
    assert!(is_hashed_as("value", s(&out, "details.0.value")));
    assert_eq!(s(&out, "entityModel"), "EXAMPLEMODEL24");
    for (i, kept) in [
        (1, "UNCONFIGURED"),
        (2, "20260810T120000Z"),
        (3, "1099511627776B"),
        (5, "Example AOC-EXAMPLE1234-XY"),
        (6, "6"),
    ] {
        assert_eq!(s(&out, &format!("details.{i}.value")), kept);
    }
    assert_eq!(s(&out, "details.4.defaultValue"), "2048MIB");
}

#[test]
fn a_json_payload_carried_as_a_string_is_opened_and_keeps_its_spelling() {
    // `deviceId` of a data drive is a JSON object, quoted, in the vendor's own spacing. The
    // key inside says which value is the serial, whatever the serial looks like; the text
    // around it stays as it was sent.
    let out = redact(json!({
        "deviceId": "{\"total_disk_count\": 6,  \"unique_device_id\": \"ex4mpl3a\", \"slot\": 1}",
    }));
    let got = s(&out, "deviceId");
    let (before, rest) = got
        .split_once("deviceId-")
        .unwrap_or_else(|| panic!("{got}"));
    assert_eq!(
        before,
        "{\"total_disk_count\": 6,  \"unique_device_id\": \""
    );
    assert_eq!(&rest[8..], "\", \"slot\": 1}", "{got}");
    assert_eq!(redact(out.clone()), out, "idempotent");

    // The same holds for a key rule anywhere: a host name inside a quoted document is named
    // by its key, and the spacing of the document is not the masker's to change.
    let out = redact(json!({
        "payload": "{ \"port\": 9440,\t\"hostname\": \"node-a.example\" }",
    }));
    let got = s(&out, "payload");
    let (before, rest) = got
        .split_once("hostname-")
        .unwrap_or_else(|| panic!("{got}"));
    assert_eq!(before, "{ \"port\": 9440,\t\"hostname\": \"");
    assert_eq!(&rest[8..], "\" }", "{got}");

    // A payload as a recording already scrubbed holds it, the key known only by its hash.
    let scrubbed = redact(json!({
        "entityDetails": [{ "name": "unique_device_id", "value": "EX4MPL3A" }],
    }));
    let name = s(&scrubbed, "entityDetails.0.name");
    let out = redact(json!({ "deviceId": format!("{{\"{name}\": \"EX4MPL3A\"}}") }));
    assert!(!s(&out, "deviceId").contains("EX4MPL3A"), "{out}");
    assert!(s(&out, "deviceId").starts_with(&format!("{{\"{name}\": \"deviceId-")));

    // Nothing to take out: byte for byte.
    let plain = "{\"total_disk_count\": 6, \"unique_device_id\": 1}";
    let out = redact(json!({ "deviceId": plain }));
    assert_eq!(s(&out, "deviceId"), plain);
}

#[test]
fn a_key_inside_a_json_payload_is_judged_like_any_other() {
    // A string is no place to hide from the key rules: a host name and a secret inside a
    // quoted document are named by their keys exactly as they would be outside it.
    let out = redact(json!({
        "payload": "{\"hostname\": \"node-a.example\", \"password\": \"hunter2-example\", \"port\": 9440}",
    }));
    let inner: Value = serde_json::from_str(s(&out, "payload")).expect("still JSON");
    assert!(s(&inner, "hostname").starts_with("hostname-"), "{inner}");
    assert_eq!(s(&inner, "password"), "[redacted]");
    assert_eq!(inner["port"], 9440);
}

#[test]
fn a_value_spelled_like_its_own_key_is_hashed_once() {
    // The substitution pass puts a hashed value out of the rest of the document, and a
    // hashed form begins with its key: a host called `hostname` must not be found again
    // inside the form that replaced it.
    let out = redact(json!({
        "blob": "{\"hostname\": \"hostname\", \"port\": 1}",
        "hostname": "hostname",
        "note": "hostname is up",
    }));
    let hashed = s(&out, "hostname").to_string();
    assert!(is_hashed_as("hostname", &hashed), "{hashed}");
    assert_eq!(s(&out, "note"), format!("{hashed} is up"));
    let inner: Value = serde_json::from_str(s(&out, "blob")).expect("still JSON");
    let values: Vec<&Value> = inner.as_object().expect("an object").values().collect();
    assert_eq!(values, [&json!(hashed), &json!(1)], "{inner}");
    assert_eq!(redact(out.clone()), out, "idempotent");
}

#[test]
fn a_bare_list_carried_as_a_string_is_judged_by_the_key_above_it() {
    // No key stands inside a list that is the whole payload, so what it holds is judged by
    // the key the payload sits under, and the list keeps the spelling it was sent in.
    let out = redact(json!({ "value": "[\"EXAMPLEDRIVE0001\", \"ok\"]" }));
    let got = s(&out, "value");
    assert!(
        got.starts_with("[\"value-") && got.ends_with("\", \"ok\"]") && got.len() == 24,
        "{got}"
    );
    assert_eq!(redact(out.clone()), out, "idempotent");
    assert_eq!(unmasked(&out, &Known::of(&[])), Vec::<String>::new());
}

#[test]
fn a_licence_identifier_is_numbered_and_never_hashed() {
    // `LIC-78123456` is the vendor's own example in the licensing document. The identifier
    // names an account, and there are fewer of them than there are hashes: a hash of one is
    // found again by counting through all of them, so no hash of one may be written. The
    // SKU-like values the same field also holds name nothing.
    let out = redact(json!([
        { "salesforceLicenseId": "LIC-78123456" },
        { "salesforceLicenseId": "LIC-78123456SE1" },
        { "salesforceLicenseId": "NUS-PRO-INCLUDED" },
        { "message": "licence LIC-78123456 expires soon" },
    ]));
    assert_eq!(s(&out, "0.salesforceLicenseId"), "LIC-X0000001");
    assert_eq!(
        s(&out, "1.salesforceLicenseId"),
        "LIC-X0000002",
        "the suffix is part of the identifier",
    );
    assert_eq!(s(&out, "2.salesforceLicenseId"), "NUS-PRO-INCLUDED");
    assert_eq!(
        s(&out, "3.message"),
        "licence LIC-X0000001 expires soon",
        "one licence, one number, wherever it stands",
    );
    assert_eq!(redact(out.clone()), out, "idempotent");

    // Whatever it is welded to, in either case, under a key that hashes and under one that
    // is otherwise left exactly as it stands.
    let out = redact(json!({
        "a": "LIC-78123456-01",
        "b": "PC_LIC-78123456",
        "c": "LIC-78123456_A",
        "d": "xLIC-78123456",
        "e": "lic-78123456",
        "licenseVersion": "LIC-78123456",
        "name": "LIC-78123456",
        "hostname": "licence LIC-78123456 server",
        "payload": "{\"id\": \"LIC-78123456\"}",
        "short": "LIC-78123",
    }));
    let text = out.to_string();
    assert!(!text.to_lowercase().contains("lic-78123456"), "{text}");
    assert!(
        !text.contains("d368226e"),
        "its hash is the identifier: {text}"
    );
    assert_eq!(s(&out, "a"), "LIC-X0000001-01");
    assert_eq!(s(&out, "licenseVersion"), "LIC-X0000001");
    assert_eq!(
        s(&out, "name"),
        "LIC-X0000001",
        "a placeholder is not hashed over"
    );
    assert_eq!(
        s(&out, "e"),
        "LIC-X0000002",
        "another spelling, another number"
    );
    assert_eq!(
        s(&out, "short"),
        "LIC-78123",
        "fewer than six digits is not one"
    );
    assert_eq!(redact(out.clone()), out, "idempotent");

    // A number already given is taken.
    let out = redact(json!({ "x": "LIC-X0000007", "y": "LIC-78123456" }));
    assert_eq!(s(&out, "y"), "LIC-X0000008");
}

#[test]
fn a_recording_numbers_its_licences_across_every_page() {
    let licences = json!([
        { "salesforceLicenseId": "LIC-78123456" },
        { "salesforceLicenseId": "LIC-78123499" },
    ]);
    let events = json!([{ "message": "licence LIC-78123499 expires soon" }]);
    // What an earlier masker made of one: under this key a hashed form is a licence's hash.
    let hashed = json!([
        { "salesforceLicenseId": "salesforceLicenseId-d368226e" },
        { "salesforceLicenseId": "LIC-78123456" },
    ]);
    let one = |docs: Vec<Value>| Recording {
        docs,
        host: String::new(),
    };
    let out = mask_corpus(vec![one(vec![licences, events]), one(vec![hashed.clone()])]);
    assert_eq!(s(&out[0].docs[0], "0.salesforceLicenseId"), "LIC-X0000001");
    assert_eq!(s(&out[0].docs[0], "1.salesforceLicenseId"), "LIC-X0000002");
    assert_eq!(
        s(&out[0].docs[1], "0.message"),
        "licence LIC-X0000002 expires soon",
        "an entity on another page names the same licence by the same number",
    );
    // Another recording counts for itself, and the hashed form is the licence it hashes.
    assert_eq!(s(&out[1].docs[0], "0.salesforceLicenseId"), "LIC-X0000001");
    assert_eq!(s(&out[1].docs[0], "1.salesforceLicenseId"), "LIC-X0000001");

    // The guard refuses both spellings and repeats neither the identifier nor its hash.
    let found = unmasked(&hashed, &Known::of(&[]));
    assert_eq!(found.len(), 2, "{found:?}");
    for f in &found {
        assert!(f.contains("licence"), "{f}");
        assert!(!f.contains("78123456") && !f.contains("d368226e"), "{f}");
    }
    for masked in &out {
        for doc in &masked.docs {
            assert_eq!(unmasked(doc, &Known::of(&[])), Vec::<String>::new());
        }
    }
}

#[test]
fn a_switch_is_named_by_its_operator_and_described_by_its_vendor() {
    let out = redact(json!({
        "switchDeviceId": "example-tor-1",
        "switchVendorInfo": "ExampleOS 1.2.3 (stable) EX1234-24S",
    }));
    assert!(s(&out, "switchDeviceId").starts_with("switchDeviceId-"));
    assert_eq!(
        s(&out, "switchVendorInfo"),
        "ExampleOS 1.2.3 (stable) EX1234-24S"
    );
}

/// Two kinds of one recording, masked one entity at a time as the recorder does.
fn recording() -> Vec<Value> {
    vec![
        json!([redact(json!({
            "clusterName": "example-cluster",
            "serialNumber": "EXAMPLEDRIVE0001",
            "parameters": [{ "paramName": "threshold" }],
        }))]),
        json!([
            redact(json!({
                "message": "External state added for cluster example-cluster",
                "title": "Cluster example-cluster: added.",
                "entityClass": "example-cluster-class",
                "$objectType": "example-cluster",
                "extId": "0a1b2c3d-0000-4000-8000-000000000001",
            })),
            redact(json!({ "text": "disk EXAMPLEDRIVE0001 crossed {threshold}" })),
        ]),
    ]
}

#[test]
fn a_value_hashed_in_one_document_is_taken_out_of_the_others() {
    // Per-entity substitution cannot do this: the hashed half and the plain half are in
    // different kinds, and after the fact only the hash of the first survives.
    let before = recording();
    assert!(before[1].to_string().contains("example-cluster"));
    let out = mask_across(before);
    let name = s(&out[0], "0.clusterName").to_string();
    let serial = s(&out[0], "0.serialNumber").to_string();
    assert_eq!(
        s(&out[1], "0.message"),
        format!("External state added for cluster {name}")
    );
    assert_eq!(s(&out[1], "0.title"), format!("Cluster {name}: added."));
    assert_eq!(
        s(&out[1], "1.text"),
        format!("disk {serial} crossed {{threshold}}"),
        "a placeholder is the product's word, hashed or not",
    );
    // A longer word that merely contains the name is another word, and schema identity
    // is never touched.
    assert_eq!(s(&out[1], "0.entityClass"), "example-cluster-class");
    assert_eq!(s(&out[1], "0.$objectType"), "example-cluster");
    assert_eq!(
        s(&out[1], "0.extId"),
        "0a1b2c3d-0000-4000-8000-000000000001"
    );

    let again = mask_across(out.clone());
    assert_eq!(again, out, "idempotent");
}

/// One page that holds `named` hashed, and what [`mask_across`] makes of `prose` beside it.
fn across(named: Value, prose: &str) -> String {
    let out = mask_across(vec![json!([redact(named)]), json!([{ "message": prose }])]);
    s(&out[1], "0.message").to_string()
}

#[test]
fn a_name_is_found_however_the_sentence_around_it_is_punctuated() {
    // A name has no shape, so it is looked for by its hash in every run of the text that
    // could be one. What stands next to it is the sentence's, not the name's.
    let host = json!({ "hostName": "node-a.corp.example" });
    let hashed = s(&redact(host.clone()), "hostName").to_string();
    for (prose, want) in [
        (
            "Could not reach node-a.corp.example.",
            "Could not reach {}.",
        ),
        ("Waiting for node-a.corp.example...", "Waiting for {}..."),
        ("(node-a.corp.example)", "({})"),
        (
            "host 'node-a.corp.example', retrying",
            "host '{}', retrying",
        ),
        ("PC_node-a.corp.example: down", "PC_{}: down"),
        ("node-a.corp.example-", "{}-"),
        // In one case throughout: the same host, as another service spells it.
        ("NODE-A.CORP.EXAMPLE is unreachable", "{} is unreachable"),
    ] {
        assert_eq!(
            across(host.clone(), prose),
            want.replace("{}", &hashed),
            "{prose}"
        );
    }

    let vm = json!({ "vmName": "db_node.v2" });
    let hashed = s(&redact(vm.clone()), "vmName").to_string();
    assert_eq!(
        across(vm, "Powered off db_node.v2."),
        format!("Powered off {hashed}.")
    );
}

#[test]
fn a_name_of_several_words_is_one_name() {
    let vm = json!({ "name": "Backup Server 01" });
    let hashed = s(&redact(vm.clone()), "name").to_string();
    assert_eq!(
        across(vm.clone(), "Snapshot of Backup Server 01 failed twice."),
        format!("Snapshot of {hashed} failed twice.")
    );
    assert_eq!(
        across(vm, "Backup Server 012 is another machine"),
        "Backup Server 012 is another machine"
    );

    // A category is hashed as the `key/value` pair it is listed as.
    let category = json!({ "vmCategories": ["Owner/Production"] });
    let hashed = s(&redact(category.clone()), "vmCategories.0").to_string();
    assert_eq!(
        across(category, "category Owner/Production was assigned"),
        format!("category {hashed} was assigned")
    );
}

#[test]
fn a_name_is_taken_apart_only_as_far_as_it_has_to_be() {
    // Whole first, then at the dots, then at the underscores, then word by word: the name
    // inside `PC_<name>` and in front of a domain is found, the name welded into a longer
    // hyphenated word is another word.
    let cluster = json!({ "clusterName": "example-cluster" });
    let hashed = s(&redact(cluster.clone()), "clusterName").to_string();
    for (prose, want) in [
        ("PC_example-cluster is up", "PC_{} is up"),
        ("example-cluster.internal answered", "{}.internal answered"),
        ("rack_example-cluster_a", "rack_{}_a"),
        ("example-cluster-class", "example-cluster-class"),
    ] {
        assert_eq!(
            across(cluster.clone(), prose),
            want.replace("{}", &hashed),
            "{prose}"
        );
    }
}

#[test]
fn a_hashed_form_is_never_taken_apart() {
    // A form begins with its key, and a key is a word like any other: something that
    // happens to be called `clusterName` must not be found inside `clusterName-0a1b2c3d`.
    let odd = json!({ "name": "clusterName", "clusterName": "example-cluster" });
    let hashed = s(&redact(odd.clone()), "name").to_string();
    assert_eq!(
        across(
            odd,
            "moved clusterName-0a1b2c3d, then clusterName, to rack 4"
        ),
        format!("moved clusterName-0a1b2c3d, then {hashed}, to rack 4")
    );
}

#[test]
fn a_word_a_dash_and_a_date_is_a_name_and_not_a_hashed_form() {
    // Eight digits are eight hex digits. What makes `<word>-<8 hex>` a form is the word: a
    // key some document holds a hashed value under. Anything else is somebody's name for a
    // backup, and it is looked for like any other name.
    let backup = json!({ "name": "backup-20260810" });
    let hashed = s(&redact(backup.clone()), "name").to_string();
    assert_eq!(
        across(backup.clone(), "restored backup-20260810 today"),
        format!("restored {hashed} today")
    );
    let docs = vec![
        json!([redact(backup)]),
        json!([{ "message": "restored backup-20260810 today" }]),
    ];
    let found = unmasked(&docs[1], &Known::of(&docs));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].ends_with(&hashed) && !found[0].contains("backup"),
        "{found:?}"
    );

    // And it is evidence of nothing. The eight digits after such a word are not the hash of
    // anything, so a value that happens to hash to them is nobody's and stays.
    let volume = redact(json!({ "name": "example-volume" }));
    let hex = &s(&volume, "name")["name-".len()..];
    let docs = vec![
        json!([{ "message": format!("restored backup-{hex} today") }]),
        json!([{ "message": "example-volume is full" }]),
    ];
    assert_eq!(mask_across(docs.clone()), docs);
    assert_eq!(unmasked(&docs[1], &Known::of(&docs)), Vec::<String>::new());
}

#[test]
fn what_is_too_short_or_is_a_reference_convicts_nothing() {
    // Five characters sit inside too many unrelated words to be put out of all of them.
    assert_eq!(
        across(json!({ "name": "lab01" }), "lab01 is up"),
        "lab01 is up"
    );
    assert_ne!(
        across(json!({ "name": "lab-01" }), "lab-01 is up"),
        "lab-01 is up"
    );
    // An entity named by its own uuid: the uuid is an extId everywhere else, and the
    // recording keeps every extId so references stay resolvable.
    let uuid = "0a1b2c3d-0000-4000-8000-000000000001";
    assert_eq!(across(json!({ "name": uuid }), uuid), uuid);
    // The hash of an address that was masked first: the address is in the documentation
    // range, which is as masked as an address gets.
    let masked = redact(json!({ "ip": "10.0.0.8" }));
    let address = s(&masked, "ip").to_string();
    let as_hashed = {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in address.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("stringValue-{:08x}", h as u32)
    };
    let out = mask_across(vec![
        json!([{ "stringValue": as_hashed }]),
        json!([{ "message": format!("{address} answered") }, { "ip": address }]),
    ]);
    assert_eq!(s(&out[1], "0.message"), format!("{address} answered"));
    assert_eq!(s(&out[1], "1.ip"), address);
}

#[test]
fn the_products_own_words_convict_nothing() {
    // The `*name` rule hashes whatever sits under a name, and some names are the product's:
    // a placeholder of an alert template, a service every role lists, an operating system,
    // a sentence the vendor wrote. Hashed under those keys, a word is evidence of nothing.
    for (key, word) in [
        ("paramName", "threshold_percent"),
        ("clientName", "ExampleService"),
        ("guestOsFullName", "Example Linux 9"),
        ("description", "Restarts the service"),
    ] {
        let prose = format!("{word} and nothing else");
        assert_eq!(across(json!({ key: word }), &prose), prose, "{key}");
    }
    // Under a key that is otherwise somebody's, the word itself is what is known: a
    // built-in category called `System`, the two counters of the lifecycle inventory.
    for word in [
        "System",
        "create",
        "unique_device_id",
        "total_sas_sata_disk_count",
    ] {
        let prose = format!("{word} and nothing else");
        assert_eq!(across(json!({ "name": word }), &prose), prose, "{word}");
        assert_eq!(across(json!({ "name": word }), word), word, "{word}");
    }
    // The product's word is left whole: a pair called `device_id` in one inventory does not
    // take the end off `unique_device_id` in another.
    let payload = "{\"unique_device_id\": 1}";
    assert_eq!(across(json!({ "name": "device_id" }), payload), payload);
    // And a bare word in another case is the product's word, not the name it resembles:
    // the device called `driver` does not take `Driver` out of every class name.
    assert_eq!(
        across(json!({ "name": "driver" }), "NIC Driver (CVM)"),
        "NIC Driver (CVM)"
    );
}

#[test]
fn the_guard_reports_a_plain_value_by_its_hash_and_never_by_itself() {
    let docs = recording();
    let known = Known::of(&docs);
    let found = unmasked(&docs[1], &known);
    assert_eq!(found.len(), 3, "{found:?}");
    for f in &found {
        assert!(
            !f.contains("example-cluster") && !f.contains("EXAMPLEDRIVE0001"),
            "{f}"
        );
    }
    assert!(found[0].starts_with("[0].message: ") && found[0].contains("clusterName-"));

    let shaped = json!([
        { "salesforceLicenseId": "LIC-78123456" },
        { "value": "EXAMPLEDRIVE0002" },
        { "entityModel": "EXAMPLEMODEL24" },
    ]);
    let found = unmasked(&shaped, &Known::of(&[]));
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains("licence") && !found[0].contains("78123456"));
    assert!(found[1].contains("serial") && !found[1].contains("EXAMPLEDRIVE0002"));

    for doc in mask_across(docs) {
        assert_eq!(unmasked(&doc, &known), Vec::<String>::new());
    }
    assert_eq!(unmasked(&redact(shaped), &known), Vec::<String>::new());
}

#[test]
fn what_the_pass_across_documents_put_out_is_reported_for_reading() {
    // That pass is the one that can take a product's word for somebody's name: a machine
    // called PRODUCTION takes the word out of every field that says it. Nothing can tell
    // the two apart, so each replacement is handed back to be read, by path and hash.
    let pages = vec![
        json!([{ "name": "PRODUCTION-01", "hostName": "pc.lab.example" }]),
        json!([{
            "environmentType": "PRODUCTION-01",
            "message": "PC_pc.lab.example cannot reach PRODUCTION-01",
        }]),
    ];
    let out = mask_corpus(vec![Recording {
        docs: pages,
        host: "pc.lab.example".into(),
    }])
    .remove(0);
    let name = s(&out.docs[0], "0.name").to_string();
    assert_eq!(s(&out.docs[1], "0.environmentType"), name);
    assert!(out.crossed[0].is_empty(), "{:?}", out.crossed[0]);
    assert_eq!(out.crossed[1].len(), 2, "{:?}", out.crossed[1]);
    assert_eq!(
        out.crossed[1][0],
        format!("[0].environmentType: plain here, hashed elsewhere as {name}")
    );
    let text = format!("{:?} {:?}", out.docs, out.crossed);
    assert!(
        !text.contains("PRODUCTION") && !text.contains("pc.lab.example"),
        "{text}"
    );
    assert!(leaks(&out.docs[1], "pc.lab.example").is_empty());

    // A fixed point: what was masked is not masked again, and nothing is left to report.
    let again = mask_corpus(vec![Recording {
        docs: out.docs.clone(),
        host: String::new(),
    }])
    .remove(0);
    assert_eq!(again.docs, out.docs);
    assert!(again.crossed.iter().all(Vec::is_empty));
}

/// A directory of fixture trees: the curated one, and whatever `trees` names.
fn trees(names: &[&str]) -> (tempfile::TempDir, Vec<std::path::PathBuf>) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("fixtures")).expect("mkdir");
    let paths = names
        .iter()
        .map(|n| {
            let p = dir.path().join(n);
            std::fs::create_dir_all(&p).expect("mkdir");
            p
        })
        .collect();
    (dir, paths)
}

fn write(p: &std::path::Path, v: &Value) {
    std::fs::create_dir_all(p.parent().expect("has parent")).expect("mkdir");
    std::fs::write(p, serde_json::to_string_pretty(v).expect("json")).expect("write")
}

fn read(p: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).expect("read")).expect("json")
}

#[test]
fn a_scrub_reads_every_file_before_it_rewrites_any() {
    // The hashed half is in one file and the plain half in another, which is how a recording
    // is laid out on disk: masking each file on its own finds nothing to do.
    let (dir, paths) = trees(&["fixtures-lab"]);
    let (curated, lab) = (dir.path().join("fixtures"), &paths[0]);
    let disks = lab.join("a/disks.json");
    let events = lab.join("events.json");
    let hashed = redact(json!({ "clusterName": "example-cluster" }));
    let name = s(&hashed, "clusterName").to_string();
    write(&disks, &json!([hashed]));
    let plain = json!([{ "message": "External state added for cluster example-cluster" }]);
    write(&events, &plain);

    scrub(std::slice::from_ref(lab), &curated, true).expect("check");
    assert_eq!(read(&events), plain, "a check writes nothing");

    // What a scrub would do, without doing it: the one file, and what was found in it.
    let (files, rewrites) = pending(std::slice::from_ref(lab), &curated).expect("pending");
    assert_eq!(files, 2);
    assert_eq!(rewrites.len(), 1);
    assert_eq!(rewrites[0].file, events.canonicalize().expect("exists"));
    assert_eq!(
        rewrites[0].crossed,
        [format!(
            "[0].message: plain here, hashed elsewhere as {name}"
        )]
    );

    scrub(std::slice::from_ref(lab), &curated, false).expect("scrub");
    assert_eq!(
        s(&read(&events), "0.message"),
        format!("External state added for cluster {name}")
    );
    assert_eq!(read(&disks), json!([{ "clusterName": name }]));
    let (_, rewrites) = pending(std::slice::from_ref(lab), &curated).expect("pending");
    assert!(rewrites.is_empty(), "a scrubbed tree is a fixed point");
}

#[test]
fn a_scrub_of_one_recording_reads_the_ones_beside_it() {
    // Two Prism Centrals of one site: the cluster one recording holds hashed is the word in
    // an event of the other. Naming one tree rewrites that tree and reads both.
    let (dir, paths) = trees(&["fixtures-lab", "fixtures-lab-other"]);
    let curated = dir.path().join("fixtures");
    let hashed = redact(json!({ "clusterName": "example-cluster" }));
    let name = s(&hashed, "clusterName").to_string();
    // Not what the masker would write, and not named: it stays as it is.
    let beside = json!([hashed, { "hostName": "node-a.example" }]);
    write(&paths[0].join("disks.json"), &beside);
    let events = paths[1].join("events.json");
    write(
        &events,
        &json!([{ "message": "cluster example-cluster added" }]),
    );
    // A path inside a recording names the whole recording.
    write(
        &paths[1].join("b/licences.json"),
        &json!([{ "id": "LIC-78123456" }]),
    );

    scrub(std::slice::from_ref(&events), &curated, false).expect("scrub");
    assert_eq!(
        s(&read(&events), "0.message"),
        format!("cluster {name} added")
    );
    assert_eq!(
        s(&read(&paths[1].join("b/licences.json")), "0.id"),
        "LIC-X0000001"
    );
    assert_eq!(read(&paths[0].join("disks.json")), beside);
}

#[test]
fn a_scrub_refuses_a_tree_that_is_not_a_recording() {
    // The curated and the demo trees are written by hand and hold invented values in the
    // very shapes the masker takes out: masking them rewrites what the suite asserts on.
    let (dir, paths) = trees(&["fixtures-demo", "fixtures-lab"]);
    let curated = dir.path().join("fixtures");
    let demo = paths[0].join("licences.json");
    let invented = json!([{ "salesforceLicenseId": "LIC-78123456", "hostName": "pc.example" }]);
    write(&demo, &invented);
    write(&curated.join("vms.json"), &invented);
    for refused in [&paths[0], &demo, &curated, &dir.path().to_path_buf()] {
        let err =
            scrub(std::slice::from_ref(refused), &curated, false).expect_err("not a recording");
        assert!(err.to_string().starts_with("refusing to scrub"), "{err}");
    }
    // Nor is a hand-written tree read for evidence or rewritten when a recording is named.
    scrub(std::slice::from_ref(&paths[1]), &curated, false).expect("an empty recording");
    assert_eq!(read(&demo), invented);
    assert_eq!(read(&curated.join("vms.json")), invented);
}
