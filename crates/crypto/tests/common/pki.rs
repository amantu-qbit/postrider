//! A certificate authority run by OpenSSL, and OpenSSL's S/MIME commands.

use super::{NOW, TempDir, have, succeed, text};
use pr_crypto::smime::{Certificate, OwnCertificate, Roots, import};
use secrecy::SecretString;
use std::process::Command;

pub const PASSWORD: &str = "correct horse";

/// The time on the clock. OpenSSL and others cannot be told to sign with another date.
pub fn clock() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// What a person's certificate usually says.
pub const PERSON: &str = "basicConstraints=critical,CA:FALSE; keyUsage=critical,digitalSignature,keyEncipherment,keyAgreement; \
     extendedKeyUsage=emailProtection,clientAuth; subjectKeyIdentifier=hash; authorityKeyIdentifier=keyid";
pub const AUTHORITY: &str = "basicConstraints=critical,CA:TRUE; keyUsage=critical,keyCertSign,cRLSign; subjectKeyIdentifier=hash";

pub struct Request<'a> {
    /// Name of the files and the owner.
    pub name: &'a str,
    pub email: Option<&'a str>,
    /// `rsa:2048`, `P-256`, …
    pub key: &'a str,
    /// Name of the authority. The certificate signs itself if it is the same.
    pub issuer: &'a str,
    pub from: &'a str,
    pub until: &'a str,
    pub extensions: &'a str,
    pub digest: &'a str,
}

impl Default for Request<'_> {
    fn default() -> Self {
        Self {
            name: "ada",
            email: Some("ada@example.org"),
            key: "rsa:2048",
            issuer: "mail-ca",
            from: "20250101000000Z",
            // Long after anybody runs these tests.
            until: "20490101000000Z",
            extensions: PERSON,
            digest: "sha256",
        }
    }
}

/// For every name there is `<name>.key`, `<name>.pem`, and `<name>.p12` with the chain.
pub struct Pki {
    pub dir: TempDir,
}

impl Pki {
    /// An authority "root" with another one below it called "mail-ca".
    pub fn new() -> Option<Self> {
        if !have("openssl") {
            return None;
        }
        let pki = Self {
            dir: TempDir::new(),
        };
        for (name, issuer) in [("root", "root"), ("mail-ca", "root")] {
            pki.issue(&Request {
                name,
                email: None,
                key: "P-256",
                issuer,
                from: "20200101000000Z",
                until: "20491231000000Z",
                extensions: AUTHORITY,
                ..Default::default()
            });
        }
        Some(pki)
    }

    pub fn openssl(&self, command: &str) -> Command {
        let mut c = Command::new("openssl");
        c.current_dir(self.dir.path())
            .args(command.split_whitespace());
        c
    }

    /// Runs OpenSSL with arguments separated by blanks, and returns its output.
    pub fn run(&self, command: &str, input: &[u8]) -> Vec<u8> {
        succeed(&mut self.openssl(command), input)
    }

    pub fn issue(&self, request: &Request<'_>) {
        let Request {
            name,
            email,
            key,
            issuer,
            from,
            until,
            extensions,
            digest,
        } = request;
        let algorithm = match key.split_once(':') {
            Some(("rsa", bits)) => format!("RSA -pkeyopt rsa_keygen_bits:{bits}"),
            _ => format!("EC -pkeyopt ec_paramgen_curve:{key} -pkeyopt ec_param_enc:named_curve"),
        };
        if !self.dir.path().join(format!("{name}.key")).exists() {
            self.run(
                &format!("genpkey -algorithm {algorithm} -out {name}.key"),
                &[],
            );
        }
        let subject = format!("/O=Example/CN={name}");
        self.run(
            &format!("req -new -key {name}.key -out {name}.csr -subj {subject} -config /dev/null"),
            &[],
        );

        let mut lines = extensions.replace("; ", "\n");
        if let Some(email) = email
            && !extensions.contains("subjectAltName")
        {
            lines += &format!("\nsubjectAltName=email:{email}");
        }
        self.dir.write("ext.cnf", lines);
        self.dir.write("index.txt", "");
        let config = "[ca]\ndefault_ca=main\n[main]\ndatabase=index.txt\nnew_certs_dir=.\npolicy=any\nunique_subject=no\n\
             rand_serial=yes\n[any]\norganizationName=optional\ncommonName=optional\nemailAddress=optional\n";
        self.dir.write("ca.cnf", config);
        let by = if issuer == name {
            "-selfsign".into()
        } else {
            format!("-cert {issuer}.pem")
        };
        self.run(
            &format!(
                "ca -batch -config ca.cnf {by} -keyfile {issuer}.key -in {name}.csr -out {name}.pem -notext \
                 -preserveDN -startdate {from} -enddate {until} -md {digest} -extfile ext.cnf"
            ),
            &[],
        );
        self.export(name, "");
    }

    /// Writes `<name>.p12`.
    pub fn export(&self, name: &str, options: &str) {
        let chain = if name == "root" || name == "mail-ca" {
            ""
        } else {
            "-certfile mail-ca.pem"
        };
        let command = format!(
            "pkcs12 -export -inkey {name}.key -in {name}.pem {chain} -out {name}.p12 {options}"
        );
        let mut command = self.openssl(&command);
        succeed(command.arg("-passout").arg(format!("pass:{PASSWORD}")), &[]);
    }

    /// Creates a certificate for a person and reads it with its key.
    pub fn person(&self, request: &Request<'_>) -> OwnCertificate {
        self.issue(request);
        self.own(request.name)
    }

    pub fn own(&self, name: &str) -> OwnCertificate {
        let password = SecretString::from(PASSWORD);
        let mut import = import(&self.dir.read(&format!("{name}.p12")), Some(&password)).unwrap();
        assert_eq!((import.own.len(), import.certificates.len()), (1, 0));
        import.own.remove(0)
    }

    pub fn certificate(&self, name: &str) -> Certificate {
        Certificate::from_bytes(&self.der(name)).unwrap()
    }

    pub fn der(&self, name: &str) -> Vec<u8> {
        self.run(&format!("x509 -in {name}.pem -outform DER"), &[])
    }

    pub fn roots(&self) -> Roots {
        let roots = Roots::new([self.der("root")]);
        assert_eq!(roots.len(), 1);
        roots
    }

    /// Whether OpenSSL accepts a signature and the certificate behind it.
    pub fn verify(&self, command: &str, input: &[u8]) -> Vec<u8> {
        self.run(
            &format!("cms -verify -CAfile root.pem -purpose smimesign -attime {NOW} {command}"),
            input,
        )
    }
}

/// GnuPG's S/MIME program, with all certificates of an authority and their keys.
pub struct Gpgsm(TempDir);

impl Gpgsm {
    pub fn new(pki: &Pki, people: &[&str]) -> Option<Self> {
        if !have("gpgsm") {
            return None;
        }
        let home = TempDir::new();
        let fingerprint = text(&pki.run("x509 -in root.pem -noout -fingerprint -sha1", &[]));
        let fingerprint = fingerprint.trim().rsplit_once('=').unwrap().1.to_owned();
        home.write("trustlist.txt", format!("{fingerprint} S relax\n"));
        home.write(
            "gpgsm.conf",
            "disable-crl-checks\ndisable-dirmngr\ndisable-policy-checks\n",
        );
        let gpgsm = Self(home);
        for name in ["root", "mail-ca"] {
            gpgsm.run(
                &format!(
                    "--import {}",
                    pki.dir.path().join(format!("{name}.pem")).display()
                ),
                &[],
            );
        }
        for name in people {
            gpgsm.import(&pki.dir.path().join(format!("{name}.p12")));
        }
        Some(gpgsm)
    }

    pub fn import(&self, file: &std::path::Path) {
        let command = format!(
            "--pinentry-mode loopback --passphrase-fd 0 --import {}",
            file.display()
        );
        self.run(&command, format!("{PASSWORD}\n").as_bytes());
    }

    pub fn command(&self, args: &str) -> Command {
        let mut c = Command::new("gpgsm");
        c.arg("--homedir")
            .arg(self.0.path())
            .args(["--batch", "--yes", "--no-tty"])
            .args(args.split_whitespace());
        c
    }

    pub fn run(&self, args: &str, input: &[u8]) -> Vec<u8> {
        succeed(&mut self.command(args), input)
    }

    /// Uses a private key, for which the password goes to the standard input.
    pub fn with_key(&self, args: &str, file: &std::path::Path) -> Vec<u8> {
        let command = format!(
            "--pinentry-mode loopback --passphrase-fd 0 --output - {args} {}",
            file.display()
        );
        self.run(&command, format!("{PASSWORD}\n").as_bytes())
    }
}

impl Drop for Gpgsm {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(self.0.path())
            .args(["--kill", "all"])
            .output();
    }
}

/// NSS, the library behind Firefox and Thunderbird, with all certificates of an authority.
pub struct Nss(TempDir);

impl Nss {
    pub fn new(pki: &Pki, people: &[&str]) -> Option<Self> {
        if !["certutil", "cmsutil", "pk12util"].into_iter().all(have) {
            return None;
        }
        let nss = Self(TempDir::new());
        let file = |name: &str| pki.dir.path().join(name).display().to_string();
        nss.run("certutil", "-N --empty-password");
        nss.run(
            "certutil",
            &format!("-A -n root -t C,C,C -i {}", file("root.pem")),
        );
        for name in people {
            nss.import(&file(&format!("{name}.p12")));
        }
        Some(nss)
    }

    pub fn import(&self, file: &str) {
        succeed(
            self.command("pk12util", &format!("-i {file}"))
                .args(["-W", PASSWORD]),
            &[],
        );
    }

    fn command(&self, program: &str, args: &str) -> Command {
        let mut c = Command::new(program);
        c.args(args.split_whitespace())
            .arg("-d")
            .arg(format!("sql:{}", self.0.path().display()));
        c
    }

    pub fn run(&self, program: &str, args: &str) -> Vec<u8> {
        succeed(&mut self.command(program, args), &[])
    }
}
