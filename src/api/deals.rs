//! Мультирасчёты: сделка, в которой банк держит деньги покупателя до выплаты.
//!
//! 1. Сделку открывает [`CreateSpDeal`] или сам платёж —
//!    [`Init::new_deal`](crate::Init::new_deal). Во втором случае номер сделки
//!    придёт в уведомлении
//!    ([`PaymentNotification::deal_id`](crate::PaymentNotification::deal_id)).
//! 2. Получателям платят методы [`InitPayout`](crate::InitPayout) и
//!    [`PayPayout`](crate::PayPayout).
//! 3. Закрывает сделку [`CloseSpDeal`] или последняя выплата с
//!    [`final_payout`](crate::InitPayout::final_payout).
//!
//! **Закрытие необратимо.** Остаток сделки уходит площадке целиком, даже если
//! получателю ещё не заплатили, и вернуть деньги покупателю через сделку
//! больше нельзя.
//!
//! Терминал Мультирасчётов банк выдаёт отдельно. Поля сделки в `Init`
//! описаны в протоколе «EACQ Мультирасчёты» 1.1, методов `createSpDeal` и
//! `closeSpDeal` в нём нет: их названия и поля известны из практики других
//! интеграций, перед запуском уточните их у банка.

use crate::api::payments::check_len;
use crate::Amount;
use serde::Serialize;

/// Тип сделки «несколько платежей — несколько выплат», единственный у банка.
pub const DEAL_TYPE_NN: &str = "NN";

/// Предел длины `PaymentRecipientId`.
const RECIPIENT_MAX: usize = 16;

pub(crate) fn check_recipient(id: &str) -> Result<(), String> {
    if id.trim().is_empty() {
        return Err("PaymentRecipientId пустой".into());
    }
    check_len("PaymentRecipientId", id, RECIPIENT_MAX)
}

/// Номер сделки выдаёт банк, и это число: на свой идентификатор площадки он
/// отвечает ошибкой 934.
pub(crate) fn check_deal_id(field: &str, id: &str) -> Result<(), String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{field} должен быть числом, которое выдал банк"));
    }
    Ok(())
}

/// Открыть сделку до платежа (`v2/createSpDeal`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct CreateSpDeal {
    /// Тип сделки, [`DEAL_TYPE_NN`].
    pub sp_deal_type: String,
}

impl CreateSpDeal {
    /// Новая сделка типа [`DEAL_TYPE_NN`].
    pub fn new() -> Self {
        Self {
            sp_deal_type: DEAL_TYPE_NN.into(),
        }
    }
}

impl Default for CreateSpDeal {
    fn default() -> Self {
        Self::new()
    }
}

impl_request!(CreateSpDeal => CreateSpDealResponse, "v2/createSpDeal");

response! {
    /// Ответ `createSpDeal`.
    pub struct CreateSpDealResponse {
        /// Идентификатор терминала.
        #[serde(default)]
        pub terminal_key: String,
        /// Номер сделки: его передают в [`Init::in_deal`](crate::Init::in_deal)
        /// и в выплаты.
        #[serde(default, alias = "DealId", deserialize_with = "crate::de::string")]
        pub sp_accumulation_id: String,
    }
}

/// Закрыть сделку (`v2/closeSpDeal`). Остаток уходит площадке, действие
/// необратимо.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct CloseSpDeal {
    /// Номер сделки.
    pub sp_accumulation_id: String,
}

impl CloseSpDeal {
    /// Закрыть сделку `deal_id`.
    pub fn new(deal_id: impl Into<String>) -> Self {
        Self {
            sp_accumulation_id: deal_id.into(),
        }
    }
}

impl_request!(CloseSpDeal => CloseSpDealResponse, "v2/closeSpDeal", {
    fn validate(&self) -> Result<(), String> {
        check_deal_id("SpAccumulationId", &self.sp_accumulation_id)
    }
});

response! {
    /// Ответ `closeSpDeal`.
    pub struct CloseSpDealResponse {
        /// Идентификатор терминала.
        #[serde(default)]
        pub terminal_key: String,
        /// Номер сделки.
        #[serde(default, alias = "DealId", deserialize_with = "crate::de::string")]
        pub sp_accumulation_id: String,
        /// Остаток, который ушёл площадке, копейки (если банк его сообщил).
        #[serde(default, deserialize_with = "crate::de::opt_u64")]
        pub platform_reward: Option<Amount>,
    }
}
