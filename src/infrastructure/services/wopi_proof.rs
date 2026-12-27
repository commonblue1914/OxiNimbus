//! The signature an editor puts on its requests (WOPI proof keys).
//!
//! An access token alone says who the person is. The proof says that the
//! request comes from the editor it was given to: whoever copies a token
//! out of a browser or a log cannot use it without the editor's private
//! key.
//!
//! The editor signs `len(token) | token | len(url) | URL | 8 | timestamp`
//! with RSA PKCS#1 v1.5 over SHA-256 and publishes the public key in its
//! discovery document. While it rotates keys it signs with both and
//! publishes both, so a host whose copy of the document is one rotation
//! behind or ahead still recognises it: `X-WOPI-Proof` is accepted with
//! either key, `X-WOPI-ProofOld` with the current key only.
//!
//! <https://learn.microsoft.com/en-us/microsoft-365/cloud-storage-partner-program/online/scenarios/proofkeys>

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey};

use crate::application::ports::office_editor_ports::ProofHeaders;

/// 1970-01-01 in .NET ticks: 100 ns steps since the year 1.
const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
const TICKS_PER_SECOND: i64 = 10_000_000;
/// How far a request's timestamp may be from now, either way.
const MAX_AGE_TICKS: i64 = 20 * 60 * TICKS_PER_SECOND;

/// A public key as published: big-endian modulus and exponent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofKey {
    modulus: Vec<u8>,
    exponent: Vec<u8>,
}

impl ProofKey {
    /// `None` when the attributes are empty (an editor without a key
    /// writes them empty) or no base64.
    pub fn from_base64(modulus: &str, exponent: &str) -> Option<Self> {
        let decode = |raw: &str| {
            STANDARD
                .decode(raw.trim())
                .ok()
                .filter(|bytes| !bytes.is_empty())
        };
        Some(Self {
            modulus: decode(modulus)?,
            exponent: decode(exponent)?,
        })
    }

    fn signed(&self, message: &[u8], signature: &[u8]) -> bool {
        let key = DecodingKey::from_rsa_raw_components(&self.modulus, &self.exponent);
        jsonwebtoken::crypto::verify(
            &URL_SAFE_NO_PAD.encode(signature),
            message,
            &key,
            Algorithm::RS256,
        )
        .unwrap_or(false)
    }
}

/// The keys of one editor's discovery document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofKeys {
    pub current: ProofKey,
    /// Collabora publishes its current key here as well.
    pub old: Option<ProofKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofCheck {
    /// Signed with the key we know as current.
    CurrentKey,
    /// Signed with the previous key only: our copy of the discovery
    /// document is newer than the editor process that sent this.
    OldKey,
    Refused(&'static str),
}

pub fn unix_to_ticks(unix_secs: i64) -> i64 {
    UNIX_EPOCH_TICKS + unix_secs * TICKS_PER_SECOND
}

fn signed_message(access_token: &str, url: &str, timestamp: i64) -> Vec<u8> {
    let url = url.to_uppercase();
    let mut message = Vec::with_capacity(20 + access_token.len() + url.len());
    for part in [access_token.as_bytes(), url.as_bytes()] {
        message.extend_from_slice(&(part.len() as u32).to_be_bytes());
        message.extend_from_slice(part);
    }
    message.extend_from_slice(&8u32.to_be_bytes());
    message.extend_from_slice(&timestamp.to_be_bytes());
    message
}

/// Check one request. `access_token` is the token as it stands in the
/// URL's query, `url` the whole address the editor called.
pub fn check(
    keys: &ProofKeys,
    access_token: &str,
    url: &str,
    headers: ProofHeaders<'_>,
    now_ticks: i64,
) -> ProofCheck {
    let (Some(proof), Some(timestamp)) = (headers.proof, headers.timestamp) else {
        return ProofCheck::Refused("proof_missing");
    };
    let Ok(timestamp) = timestamp.trim().parse::<i64>() else {
        return ProofCheck::Refused("proof_timestamp_unreadable");
    };
    if now_ticks.saturating_sub(timestamp).saturating_abs() > MAX_AGE_TICKS {
        return ProofCheck::Refused("proof_too_old");
    }
    let Ok(proof) = STANDARD.decode(proof.trim()) else {
        return ProofCheck::Refused("proof_invalid");
    };
    let proof_old = headers
        .proof_old
        .and_then(|raw| STANDARD.decode(raw.trim()).ok());

    let message = signed_message(access_token, url, timestamp);
    if keys.current.signed(&message, &proof)
        || proof_old.is_some_and(|sig| keys.current.signed(&message, &sig))
    {
        ProofCheck::CurrentKey
    } else if keys
        .old
        .as_ref()
        .is_some_and(|old| old.signed(&message, &proof))
    {
        ProofCheck::OldKey
    } else {
        ProofCheck::Refused("proof_invalid")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Microsoft's own test vectors, so this agrees with the protocol and
    /// not only with itself (Office-Online-Test-Tools-and-Documentation,
    /// samples/python/proof_keys/tests.py, MIT).
    const MODULUS: &str = "0HOWUPFFgmSYHbLZZzdWO/HUOr8YNfx5NAl7GUytooHZ7B9QxQKTJpj0NIJ4XEskQW8e4dLzRrPbNOOJ+KpWHttXz8HoQXkkZV/gYNxaNHJ8/pRXGMZzfVM5vchhx/2C7ULPTrpBsSpmfWQ6ShaVoQzfThFUd0MsBvIN7HVtqzPx9jbSV04wAqyNjcro7F3iu9w7AEsMejHbFlWoN+J05dP5ixryF7+2U5RVmjMt7/dYUdCoiXvCMt2CaVr0XEG6udHU4iDKVKZjmUBc7cTWRzhqEL7lZ1yQfylp38Nd2xxVJ0sSU7OkC1bBDlePcYGaF3JjJgsmp/H5BNnlW9gSxQ==";
    const OLD_MODULUS: &str = "u/ppb/da4jeKQ+XzKr69VJTqR7wgQp2jzDIaEPQVzfwod+pc1zvO7cwjNgfzF/KQGkltoOi9KdtMzR0qmX8C5wZI6wGpS8S4pTFAZPhXg5w4EpyR8fAagrnlOgaVLs0oX5UuBqKndCQyM7Vj5nFd+r53giS0ch7zDW0uB1G+ZWqTZ1TwbtV6dmlpVuJYeIPonOJgo2iuh455KuS2gvxZKOKR27Uq7W949oM8sqRjvfaVf4xDmyor++98XX0zadnf4pMWfPr3XE+bCXtB9jIPAxxMrALf5ncNRhnx0Wyf8zfM7Rfq+omp/HxCgusF5MC2/Ffnn7me/628zzioAMy5pQ==";
    const EXPONENT: &str = "AQAB";

    /// (address up to the token, token, ticks, proof, proof old, expected)
    #[rustfmt::skip]
    const VECTORS: &[(&str, &str, i64, &str, &str, ProofCheck)] = &[
        (
            // test_proof_current_key1
            "https://contoso.com/wopi/files/vHxYyRGM8VfmSGwGYDBMIQPzuE+sSC6kw+zWZw2Nyg?access_token=",
            "yZhdN1qgywcOQWhyEMVpB6NE3pvBksvcLXsrFKXNtBeDTPW%2fu62g2t%2fOCWSlb3jUGaz1zc%2fzOzbNgAredLdhQI1Q7sPPqUv2owO78olmN74DV%2fv52OZIkBG%2b8jqjwmUobcjXVIC1BG9g%2fynMN0itZklL2x27Z2imCF6xELcQUuGdkoXBj%2bI%2bTlKM",
            635655897610773532,
            "IflL8OWCOCmws5qnDD5kYMraMGI3o+T+hojoDREbjZSkxbbx7XIS1Av85lohPKjyksocpeVwqEYm9nVWfnq05uhDNGp2MsNyhPO9unZ6w25Rjs1hDFM0dmvYx8wlQBNZ/CFPaz3inCMaaP4PtU85YepaDccAjNc1gikdy3kSMeG1XZuaDixHvMKzF/60DMfLMBIu5xP4Nt8i8Gi2oZs4REuxi6yxOv2vQJQ5+8Wu2Olm8qZvT4FEIQT9oZAXebn/CxyvyQv+RVpoU2gb4BreXAdfKthWF67GpJyhr+ibEVDoIIolUvviycyEtjsaEBpOf6Ne/OLRNu98un7WNDzMTQ==",
            "lWBTpWW8q80WC1eJEH5HMnGka4/LUF7zjUPqBwRMO0JzVcnjICvMP2TZPB2lJfy/4ctIstCN6P1t38NCTTbLWlXuE",
            ProofCheck::CurrentKey,
        ),
        (
            // test_proof_current_key2
            "https://contoso.com/wopi/files/JIB9h+LJpZWBDwvoIiQ5p3115zJWDecpGF9aCm1vOa5UMllgC7w?access_token=",
            "RLoY%2f3D73%2fjwt6IQqR1wHqCEKDxRf2v0GPDa0ZHTlA6ik1%2fNBHDD6bHCI0BQrvacjNBL8ok%2fZsVPI%2beAIA5mHSOUbhW9ohowwD6Ljlwro2n5PkTBh6GEYi2afuCIQ8mjXAUdvEDg3um2GjJKtA%3d%3d",
            635655897361394523,
            "x0IeSOjUQNH2pvjMPkP4Jotzs5Weeqms4AlPxMQ5CipssUJbyKFjLWnwPg1Ac0XtSTiPD177BmQ1+KtmYvDTWQ1FmBuvpvKZDSKzXoT6Qj4LCYYQ0TxnN/OT231+qd50sOD8zAxhfXP56qND9tj5xqoHMa+lbuvNCqiOBTZw5f/dklSK7Wgdx7ST3Dq6S9xxDUfsLC4Tjq+EsvcdSNIWL/W6NRZdyWqlgRgE6X8t/2iyyMypURdOW2Rztc6w/iYhbuh22Ul6Jfu14KaDo6YkvBr8iHlK4CcQST9i0u044y1Jnh34UK4EPdVRZrvTmeJ/5DFLWOqEwvBlW2bpoYF+9A==",
            "etYRI9UT6q8jA6PHMMmuGa8NbyIlbTHMHmJZqaCOh2GCpv7um2q7+7oaDFqAV/UP+2N85yZXvZgt9kTOUCwIdggUQVeJluNCwf1B5NsN/7n2aQF9LnWyYK8kK/3xvQKQrj4n24jk2MnHcX1tk8H/qLxq2DbPzi6ROoSgs2ZK8nmzhSPF74jnLCrwiwGgnVZV6gIhlAKCcUGtdrT60sgD/wpJGQQ0M59VDQhf1aDj5bUotf8RXovY8Gl0lpguvN4+EsEjpbVjdV9hxWs7c03JDdoz7mzFUWErSly9IzYXNfuFZMnSXpF3lGiprVJvW34Bu2gTo/cLq4LQoABkNCmd4g==",
            ProofCheck::CurrentKey,
        ),
        (
            // test_old_proof_current_key1
            "https://contoso.com/wopi/files/RVQ29k8tf3h8cJ/Endy+aAMPy0iGhLatGNrhvKofPY9p2w?access_token=",
            "zo7pjAbo%2fyof%2bvtUJn5gXpYcSl7TSSx0TbQGJbWJSll9PTjRRsAbG%2fSNL7FM2n5Ei3jQ8UJsW4RidT5R4tl1lrCi1%2bhGjxfWAC9pRRl6J3M1wZk9uFkWEeGzbtGByTkaGJkBqgKV%2ffxg%2bvATAhVr6E3LHCBAN91Wi8UG",
            635655898374047766,
            "qQhMjQf9Zohj+S/wvhe+RD6W5TIEqJwDWO3zX9DB85yRe3Ide7EPQDCY9dAZtJpWkIDDzU+8FEwnexF0EhPimfCkmAyoPpkl2YYvQvvwUK2gdlk3WboWOVszm17p4dSDA0TDMPYsjaAGHKM/nPnTyIMzRyArEzoy2vNkLEP6qdBIuMP2aCtGsciwMjYifHYRIRenB7H7I+FkwH0UaoTUCoo2PJkyZjy1nK6OwGVWaWG0G8g7Zy+K3bRYV+7cNaM5SB720ezhmYYJJvsIdRvO7pLsjAuTo4KJhvmVFCipwyCdllVHY83GjuGOsAbHIIohl0Ttq59o0jp4w2wUs8U+mQ==",
            "PjKR1BTNNnfOrUzfo27cLIhlrbSiOVZaANadDyHxKij/77ZYId+liyXoawvvQQPgnBH1dW6jqpr6fh5ZxZ9IOtaV+cTSUGnGdRSn7FyKs1ClpApKsZBO/iRBLXw3HDWOLc0jnA2bnxY8yqbEPmH5IBC9taYzxnf7aGjc6AWFHfs6AEQ8lMio6UoASNzjy3VVNzUX+CK+e5Z45coT0X60mjaJmidGfPdWIfyUw8sSuUwxQa1uNXAd8IceRUL7j5s9/kk7EwsihCw1Y3L+XJGG5zMsGhM9bTK5mvxj30UdmZORouNHdywOfdHaB1iOeKOk+yvWFMW3JsYShWbUhZUOEQ==",
            ProofCheck::CurrentKey,
        ),
        (
            // test_old_proof_current_key2
            "https://contoso.com/wopi/files/s/3BPN8mUjJJAQS+aOFtFm6CU+YNpRICIR2M7mQLeQ90BA?access_token=",
            "2rZvm60097vFfXK01cylEhaYU26CbpsoEdVdk%2fDK2JzBjg185nE69CCklY36u2Thrx9DyLdNZGsbRorX12TK%2b6XW8ka%2fKSukXl9N3dkOLlZxe%2bTQhhDlcymhYZ%2fnYx282ZrnI8gdIob0nmlYAIaSDRg0ZVx%2f%2bnSV8X8cHsiMvftBkQQ%2bJgqOU1le3OimjHOiDg%3d%3d",
            635655899172093398,
            "nLwR4nbFq8F/RLuAQ0Yby/avSJcpktZh+JlWonkXuVunTw+BZ+F84c3i1+0o7QoPQRkYmy/HEYhFoYVghkhQJzFXf98sYxb52SvDz/pl3G/gTgCcdcqkfRSMtaslkRX1VKC3YX42ksIL0LzM4wiCOJfT70i+2Yr5EQRWi6b2JELrAqPuNkxpuUUZ3DtEXsO9r6a4WkEwJesmqcqaQpMUvQ6cAkShgY7p0gAQeL//GG6wSpDaaA3QqKBcmBgzAatCaqg9NXiPjviZdoHgnbIRjBEhtH/WG00py/tsGMoIh6R9VfnC4jEWWymB5mIiXxW1gBuL63QvQqiL1S8FQ2Xo+g==",
            "M7R/iGyWInpWKl1+aAPuB2yVAwWaHTi504c87V0p35PzDyTh+K6fn20ygKmxf9suN9pq+/rMtUXhvM/zCyam0dZFuWpFOI22U0AjQxIJ4ZBH+zT+e/QeNmS7w4ctxUnDJ0zGsJ/DxaC0/DAkiIMOfXgb8FMPA/Z/HY+e1C6rRsoMXy0XGoTwzIDiI6wzPVr6FJpkktwO+eCNMyxnAODhlK+nubIhvmVEzWtenMXX8a2eJ3mFquNC7Le6shiUxZA03MgqknwjasNaGPrdpJYjxCwzH3LnHPOHxVY2HcjjTQTNHO8HEPCoSw9bi5a7XFS2loQM/tm0WknBe9+q4fpMMw==",
            ProofCheck::CurrentKey,
        ),
        (
            // test_proof_old_key1
            "https://contoso.com/wopi/files/DJNj59eQlM6BvwzAHkykiB1vNOWRuxT487+guv3v7HexfA?access_token=",
            "pbocsujrb9BafFujWh%2fuh7Y6S5nBnonddEzDzV0zEFrBwhiu5lzjXRezXDC9N4acvJeGVB5CWAcxPz6cJ6FzJmwA4ZgGP6FaV%2b6CDkJYID3FJhHFrbw8f2kRfaceRjV1PzXEvFXulnz2K%2fwwv0rF2B4A1wGQrnmwxGIv9cL5PBC4",
            635655898062751632,
            "qF15pAAnOATqpUTLHIS/Z5K7OYFVjWcgKGbHPa0eHRayXsb6JKTelGQhvs74gEFgg1mIgcCORwAtMzLmEFmOHgrdvkGvRzT3jtVVtwkxEhQt8aQL20N0Nwn4wNah0HeBHskdvmA1G/qcaFp8uTgHpRYFoBaSHEP3AZVNFg5y2jyYR34nNj359gktc2ZyLel3J3j7XtyjpRPHvvYVQfh7RsArLQ0VGp8sL4/BDHdSsUyJ8FXe67TSrz6TMZPwhEUR8dYHYek9qbQjC+wxPpo3G/yusucm1gHo0BjW/l36cI8FRmNs1Fqaeppxqu31FhR8dEl7w5dwefa9wOUKcChF6A==",
            "KmYzHJ9tu4SXfoiWzOkUIc0Bh8H3eJrA3OnDSbu2hT68EuLTp2vmvvFcHyHIiO8DuKj7u13MxkpuUER6VSIJp3nYfm91uEE/3g61V3SzaeRXdnkcKUa5x+ulKViECL2n4mpHzNnymxojFW5Y4lKUU4qEGzjE71K1DSFTU/CBkdqycsuy/Oct8G4GhA3O4MynlCf64B9LIhlWe4G+hxZgxIO0pq7w/1SH27nvScWiljVqgOAKr0Oidk/7sEfyBcOlerLgS/A00nJYYJk23DjrKGTKz1YY0CMEsROJCMiW11caxr0aKseOYlfmb6K1RXxtmiDpJ2T4y8jintjEdzEWDA==",
            ProofCheck::OldKey,
        ),
        (
            // test_proof_old_key2
            "https://contoso.com/wopi/files/UzfEboK8w9Eal86Vk4xzIkGwUeMAiFaNF14FfQETzQ72LPw?access_token=",
            "%2foBUJRjT2EVSVaB0Bjl2BCC7bXkN674bwppkzj2H9Elj2G%2bVGl06EzVgv62BqIW17gZZUweK%2fBPCOWN%2bbwoHy2BWES7J4OrDgFpErCsRmRkUr982LaFC2Nxb0%2bH6u6MrWfRMK5dX6w0cltOtRU%2fnsJ9JasAq0J2%2fEzhRbQwIyMQ%3d",
            635655898147049273,
            "egEcu5FlU9q+u+d5WQ/Z1nYbttR+0iWsLh2BgiyzAq93sQFyvQ5XSCW5i/V7rt9HDewnmvIXsak5ayeoX2aDNgsVM8gSI533tO9dv/33vBM6MAzNLXP3v5rNI/TaTXcfm4Q1bIoE5RFVZUSPH73B3p1Oon0Hhhd1CysFGv6ue00CT1Dgpu/w5cVElQxZmWmguD5hEFgmg9IGKuSJ1CdVeJLcTbdKWhJnTl/G4+SpXfWBnvTBXSzLK+PdtfVCxh/bPO/FJNRWNAg+UgdVAXnLN79faiioG27lXGVrodpVgW8qdANvDkjQbn7z7jXmQmv8ksVQgHfZel963NXRty5pDg==",
            "AQUuboqy0JFnMgWfaz8o6V3YDCd6fwQlmkM5cNxCK1ikLK03W4R3xjazBevNja70i3y0JYZ3GvTlJy4ZsEfYf+DRhfzgSuxExpTvNB5RMUvi/kNRTlrMNm6JQrLr2rTY5A+FvQ8YErnKSl5gqh9vb4b47sRdQNvYL5hiVI+Qd4AGAwN9dSq/IJo3jHtivPSGMEfuqozoX3/GQEYfRf5dv58Rjeo5XRiDvuSDhPOacdoL/DFc/ksC0u9vN4qmoTSvt313p/FhFZ9T3NZYi/dv63XP8DJLWs3HMauzGiKFbvKaxDYb2K2llM1CRM2PbKproARMUR6oYYzwNKtg/Q7qIw==",
            ProofCheck::OldKey,
        ),
        (
            // test_invalid1
            "https://contoso.com/wopi/files/Dy07US/uXVeOMwgyEqGqeVNnyOoaRxR+es2atR08tZPMatf0gf0?access_token=",
            "7DHGrfxYtgXxfaXF%2benHF3PTGMrgNlYktkbQB8q%2fn2aQwzYQ6qTmqNJRnJm5QIMXS7WbIxMy0LXaova2h687Md4%2bNTazty3P7HD3j5q9anbCuLsUJHtSXfKANUetLyAjFWq6egtMZJSHzDajO0EaHTeA9M7zJg1j69dEMoLmIbxP03kwAvBrdVQmjFdFryKw",
            635655899260461032,
            "Y/wVmPuvWJ5Q/Gl/a5mCkTrCKbfHWYiMG6cxmJgD+M/yYFzTsfcgbK2IRAlCR2eqGx3a5wh5bQzlC6Y/sKo2IE9Irz/NHFpV55zYfdwDi5ccwXSd34jWVUgkM3uL1r6KVmHcQH/ew10p54FVatXatuGp2Y+cq9BScYV1a45U8fs9zYoZcTAYvdWeYXmJbRGMOLLxab3fOiulPmbw+gOqpYPbuInc0yut6eGxAUmY1ENxpN7nbUqI3LbJvmE3PuX8Ifgg3RCsaFJEqC6JR36MjG+VqoKaFI6hh/ZWLR4y7FBarSmQBr2VlAHrcWCJIMXoOOKaHdsDfNCb3A24LFvdAQ==",
            "Pdbk1FoAB4zhxaDptfVOwTCmrNgWO6zdokoI3VYO8eshE9nJR1Rzr9K2666za29IfT050jJX0EBanIXAawL4rFA6swPHYQAzf3pWJqwvqIbaLYvi4104IBWhm9XdZ7C1jDUmG8DgwbKrXZfg7xxZ/hzPlwEp5Y9ZijD/ReAgRs0Va8/ytWc3AJ+121Q1Ss9U8vD08K5+wg1PVYyNa2YGBpVJbt2ZSt8dvuciWZujFDTzgLvRr6w17kg6+jkiwJyz2ZIL6ytyiUE1oJzsbslIZN3yGHEcmXZZ8Xz5q8fzrLUVmRx1kX6FE2QzRe4+6Q+qNeI8Ct7dj7JBBdbK2Jq+6A==",
            ProofCheck::Refused("proof_invalid"),
        ),
        (
            // test_invalid2
            "https://contoso.com/wopi/files/6XZhdjvt6/cdJvXdBI1bdlIkhIjJPnb9HgWzZX7V2d8?access_token=",
            "itKqYThsIRPrrctbu%2bh7%2fMcYvNZiVKc5Un50ZqjKtvhVwz0XcObcEVm5rghR4PmrUG0P28QnQTYrcQ65%2bLtrIfbTBferY4zhPKt9qKaf6HKEyRU7utszLoIG7P7XIhmdTo0RftsCAO3gLp4ZqZiQi4icNS6mMGYboNZ1pHaNCRmR31oZjmqWgcknWow8",
            635655897692506269,
            "Bu+myEy45g0hyKJycD7BYoDH+s10yvuH79Iq3OLz4w/o7gT8orKRrZ4KggJUWMzRPPSgg+CqEf6zdNm6kFrxf/zXCXTqa/bEzmJPNBby+r0jlyz2KFsOkxJ/mzVMKJltG0le56NJim21ZU4AwN0KiB6TZ56ruu/ma014proZWJt/H0qye/pNz5ZyYdyc1khgzKf/8o6sCgh6+VEZx93BjAUyMJr6OS9nYq1B8XGei/sE4xdgbrIGW0Jwjl2hxqBQTn1VL0jyljbjuG+vy83QaeBSB4TGLljHZFgYp6ARCX7v3NHO0MicJtTpLdpsB9dlLkbms/BcJd1gK7m5dDJK1A==",
            "CDU9l+cyr82vrUnyhdTh1P4jDwL82c//XrTWU/rPeTyB9Ko6z2aNCs893GEB3jICY7mDZ4t0sA5z/lpN83UyfH1uVqnEB92zCQsJTkXMdNG9dsK64G6RxIVbmhJkV5xiJvERCRnJJTcQg4ymeXQ3cuXAcN9XhStK8FCxBhxGMJsmlY2tahxdTEIHXHVagvdyB1UY0V1rv+OAOnCGaTs0yyBA0Mo5nmTSNF8VnYmqsmbXyyDPJJTsqallyJPxvdrLPeiBq1JHMr3b8dgel1jfweDR4mD9pHn3O9eaHN8b6xlLc+dIpwvcflzyhhEL5JKEUtO6EKbfakZTUeS86BuBZA==",
            ProofCheck::Refused("proof_invalid"),
        ),
    ];

    fn keys() -> ProofKeys {
        ProofKeys {
            current: ProofKey::from_base64(MODULUS, EXPONENT).expect("a key"),
            old: ProofKey::from_base64(OLD_MODULUS, EXPONENT),
        }
    }

    #[test]
    fn microsofts_vectors_are_judged_as_published() {
        for (n, (prefix, token, ticks, proof, proof_old, expected)) in VECTORS.iter().enumerate() {
            let timestamp = ticks.to_string();
            let got = check(
                &keys(),
                token,
                &format!("{prefix}{token}"),
                ProofHeaders {
                    proof: Some(proof),
                    proof_old: Some(proof_old),
                    timestamp: Some(&timestamp),
                },
                *ticks,
            );
            assert_eq!(got, *expected, "vector {n}");
        }
    }

    fn first() -> (String, &'static str, String, ProofHeaders<'static>, i64) {
        let (prefix, token, ticks, proof, proof_old, _) = VECTORS[0];
        (
            format!("{prefix}{token}"),
            token,
            ticks.to_string(),
            ProofHeaders {
                proof: Some(proof),
                proof_old: Some(proof_old),
                timestamp: None,
            },
            ticks,
        )
    }

    /// A captured request is worth nothing after 20 minutes, and one byte
    /// of difference in token or address is another request.
    #[test]
    fn a_proof_holds_for_its_request_and_twenty_minutes() {
        let (url, token, stamp, headers, ticks) = first();
        let headers = ProofHeaders {
            timestamp: Some(&stamp),
            ..headers
        };
        let minute = 60 * TICKS_PER_SECOND;
        let at = |now| check(&keys(), token, &url, headers, now);
        assert_eq!(at(ticks + 19 * minute), ProofCheck::CurrentKey);
        assert_eq!(
            at(ticks + 21 * minute),
            ProofCheck::Refused("proof_too_old")
        );
        assert_eq!(
            at(ticks - 21 * minute),
            ProofCheck::Refused("proof_too_old")
        );
        assert_eq!(
            check(
                &keys(),
                token,
                &url.replace("/files/", "/filez/"),
                headers,
                ticks
            ),
            ProofCheck::Refused("proof_invalid")
        );
        assert_eq!(
            check(&keys(), "another", &url, headers, ticks),
            ProofCheck::Refused("proof_invalid")
        );
    }

    #[test]
    fn missing_or_garbled_headers_are_refused() {
        let (url, token, stamp, headers, ticks) = first();
        let run = |h: ProofHeaders<'_>| check(&keys(), token, &url, h, ticks);
        assert_eq!(run(headers), ProofCheck::Refused("proof_missing"));
        assert_eq!(
            run(ProofHeaders::default()),
            ProofCheck::Refused("proof_missing")
        );
        assert_eq!(
            run(ProofHeaders {
                timestamp: Some("yesterday"),
                ..headers
            }),
            ProofCheck::Refused("proof_timestamp_unreadable")
        );
        assert_eq!(
            run(ProofHeaders {
                proof: Some("not base64!"),
                timestamp: Some(&stamp),
                ..headers
            }),
            ProofCheck::Refused("proof_invalid")
        );
    }

    /// Collabora without a key file publishes empty attributes.
    #[test]
    fn empty_attributes_are_no_key() {
        assert_eq!(ProofKey::from_base64("", ""), None);
        assert_eq!(ProofKey::from_base64(MODULUS, ""), None);
    }

    #[test]
    fn ticks_match_dotnet() {
        // 2015-01-01T00:00:00Z, from DateTime.Ticks.
        assert_eq!(unix_to_ticks(1_420_070_400), 635_556_672_000_000_000);
    }
}
