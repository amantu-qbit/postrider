use super::*;
use crate::testing::TempDir;
use std::sync::Mutex;
use std::sync::mpsc;

fn dirs(tmp: &TempDir) -> Dirs {
    let mut d = Dirs::prepare(Some(tmp.path().join("data"))).unwrap();
    d.runtime = tmp.path().join("run");
    crate::dirs::private_dir(&d.runtime).unwrap();
    d
}

fn first(dirs: &Dirs) -> Instance {
    match claim(dirs, &Request::default()).unwrap() {
        Claim::First(i) => i,
        Claim::Passed => panic!("nobody else is there"),
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn the_second_start_passes_on_what_it_wants() {
    let tmp = TempDir::new("second");
    let dirs = dirs(&tmp);
    let rt = runtime();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let _guard = rt.enter();
    let _running = first(&dirs).listen(move |r| {
        tx.lock().unwrap().send(r).unwrap();
        std::future::ready(())
    });
    let wanted = Request {
        mailto: Some("mailto:ä@example.org?body=1%0A2\n".into()),
        token: Some("t".into()),
        ..Default::default()
    };
    for _ in 0..3 {
        assert!(matches!(claim(&dirs, &wanted), Ok(Claim::Passed)));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), wanted);
    }
}

#[test]
fn a_start_while_the_first_one_stops_becomes_the_next() {
    let tmp = TempDir::new("handover");
    let dirs = dirs(&tmp);
    let rt = runtime();
    let _guard = rt.enter();
    let (lock, listening) = first(&dirs).listen(|_| std::future::ready(()));
    drop(listening);
    let next = std::thread::spawn({
        let dirs = dirs.clone();
        move || claim(&dirs, &Request::default())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!next.is_finished(), "the lock is still held");
    drop(lock);
    assert!(matches!(next.join().unwrap(), Ok(Claim::First(_))));
}

#[test]
fn a_socket_left_over_from_a_crash_is_no_program() {
    let tmp = TempDir::new("stale");
    let dirs = dirs(&tmp);
    drop(std::os::unix::net::UnixListener::bind(dirs.runtime.join("instance")).unwrap());
    assert!(dirs.runtime.join("instance").exists());
    let rt = runtime();
    let _guard = rt.enter();
    let _running = first(&dirs).listen(|_| std::future::ready(()));
    assert!(matches!(
        claim(&dirs, &Request::default()),
        Ok(Claim::Passed)
    ));
}

#[test]
fn nonsense_and_silence_do_not_stop_the_first_one() {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    let tmp = TempDir::new("noise");
    let dirs = dirs(&tmp);
    let rt = runtime();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let _guard = rt.enter();
    let _running = first(&dirs).listen(move |r| {
        tx.lock().unwrap().send(r).unwrap();
        std::future::ready(())
    });
    let connect = || UnixStream::connect(dirs.runtime.join("instance")).unwrap();
    let _silent = connect();
    for noise in [
        &b"\n"[..],
        b"{\n",
        b"[1]\n",
        b"\xff\xff\n",
        br#"{"mailto":5}
"#,
    ] {
        let mut s = connect();
        s.write_all(noise).unwrap();
        let mut answer = Vec::new();
        let _ = s.read_to_end(&mut answer);
        assert!(answer.is_empty(), "{noise:?}");
    }
    // More than fits: refused, not collected.
    let mut s = connect();
    let _ = s.write_all(&vec![b' '; 2 * LONGEST_MESSAGE]);
    let mut answer = Vec::new();
    let _ = s.read_to_end(&mut answer);
    assert!(answer.is_empty());
    assert!(rx.try_recv().is_err());
    assert!(matches!(
        claim(&dirs, &Request::default()),
        Ok(Claim::Passed)
    ));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        Request::default()
    );
}
