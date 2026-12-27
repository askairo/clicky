#![cfg(any(target_os = "macos", target_os = "windows"))]

use clicky_lib::native_credential_smoke as vault;
use uuid::Uuid;

struct Cleanup {
    reference: String,
    armed: bool,
}

impl Cleanup {
    fn checked(&mut self) -> Result<(), &'static str> {
        let _ = vault::delete(&self.reference);
        match vault::read(&self.reference) {
            Ok(None) => {
                self.armed = false;
                Ok(())
            }
            Ok(Some(_)) => Err("native credential remained after cleanup"),
            Err(_) => Err("native credential cleanup could not be verified"),
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }

        let _ = vault::delete(&self.reference);
        match vault::read(&self.reference) {
            Ok(None) => self.armed = false,
            Ok(Some(_)) | Err(_) => {
                eprintln!("native credential smoke fallback cleanup could not be verified");
            }
        }
    }
}

#[test]
fn native_credential_store_write_read_update_delete() {
    if std::env::var("CLICKY_NATIVE_CREDENTIAL_SMOKE").as_deref() != Ok("1") {
        eprintln!("native credential smoke skipped; opt in only on an isolated CI store");
        return;
    }

    let reference = format!("m4-native-smoke-{}", Uuid::new_v4());
    match vault::read(&reference) {
        Ok(None) => {}
        Ok(Some(_)) => panic!("generated native credential reference already exists"),
        Err(error) => panic!("generated native credential absence could not be confirmed: {error}"),
    }

    let mut cleanup = Cleanup {
        reference: reference.clone(),
        armed: true,
    };
    let first_value = format!("synthetic-first-{}", Uuid::new_v4());
    let updated_value = format!("synthetic-updated-{}", Uuid::new_v4());

    let operation = (|| -> Result<(), &'static str> {
        vault::write(&reference, &first_value).map_err(|_| "native credential write failed")?;
        let read_back = vault::read(&reference).map_err(|_| "native credential read failed")?;
        if read_back.as_deref() != Some(first_value.as_str()) {
            return Err("written credential did not round-trip");
        }

        vault::write(&reference, &updated_value).map_err(|_| "native credential update failed")?;
        let read_back =
            vault::read(&reference).map_err(|_| "updated native credential read failed")?;
        if read_back.as_deref() != Some(updated_value.as_str()) {
            return Err("updated credential did not round-trip");
        }

        vault::delete(&reference).map_err(|_| "native credential delete failed")?;
        if !matches!(vault::read(&reference), Ok(None)) {
            return Err("deleted credential was not confirmed absent");
        }
        Ok(())
    })();

    let cleanup_result = cleanup.checked();
    match (operation, cleanup_result) {
        (Ok(()), Ok(())) => {}
        (Err(operation_error), Ok(())) => panic!("{operation_error}"),
        (Ok(()), Err(cleanup_error)) => panic!("{cleanup_error}"),
        (Err(operation_error), Err(cleanup_error)) => {
            panic!("{operation_error}; {cleanup_error}");
        }
    }
}
