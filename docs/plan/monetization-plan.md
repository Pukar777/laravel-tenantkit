# Monetization and Payments Plan

Date: 2026-12-08. Status: Draft for owner review. All prices are **hypotheses to validate**, not decisions. Legal and tax points need professional advice in the country where the business is registered.

There are three separate money flows, built in this order:

| # | Flow | Who pays whom | Starts |
|---|---|---|---|
| 1 | Package revenue | Companies → us (sponsorship, Pro licences, support) | Track B, after traction |
| 2 | Billing add-on | Customers' end users → customers' SaaS (we supply the code) | Track B |
| 3 | Platform | SaaS operators → us (hosting); their end users → them, with us optionally taking a fee | Track C, gated |

The core package stays **MIT and free forever**. This respects the PROJECT.md non-goal "Building a SaaS billing platform": billing lives in a separate, optional crate and never in core.

---

## 1. Track B: Package revenue

### 1.1 Sponsorship (start at v0.1)
- GitHub Sponsors and Open Collective, linked from the README and docs.
- A sponsor tier that includes logo placement in the docs.
- Cost to set up is close to zero. Expect small income until adoption grows.

### 1.2 Pro add-ons (start after v0.4, if traction gate met)
Commercial-licence crates delivered from a private registry or private git (in the style of Spatie or Laravel Nova). Candidate add-ons, ranked by likely value:

1. **Tenant admin dashboard**: an Inertia UI for listing, creating, suspending, impersonating, migrating and viewing the health of tenants.
2. **Backup and restore**: per tenant, scheduled, to S3, with point-in-time restore for DB-per-tenant.
3. **Migration orchestrator at scale**: rolling or canary tenant migrations, resume after failure, a progress UI.
4. **Billing add-on Pro features** (§2): metered usage, dunning, tax.
5. **Tenant SSO**: SAML and OIDC per tenant.

Hypothesis pricing: a per-company annual licence (for example "Solo", "Team" and "Agency" tiers), with updates for a year. Validate this with early users before building.

**Distribution:** private cargo registry (for example Cloudsmith, or a self-hosted kellnr) with per-customer tokens, or per-customer access to a private GitHub repo. Licence checks are contractual, not DRM. Never phone home from customer apps.

### 1.3 Support and services
- Paid support plans (response-time SLAs), migration consulting (for example "move from stancl/tenancy PHP to Laravel Rust"), and security reviews of customer setups.

### 1.4 Collecting our own revenue
- Use a **Merchant of Record** (Paddle or Lemon Squeezy) for licences at the start. The MoR handles global VAT and sales tax, invoices and refunds, and works in more countries than Stripe direct. Switch to Stripe Billing later if volume justifies it.

---

## 2. Billing add-on: `tenantkit-billing`

Helps customers charge their own users. It is tenant-aware billing, not a payments processor.

**Pre-check (research task):** see whether Laravel Rust has, or plans, a Cashier-style package. If it does, integrate with it instead of duplicating it.

### Scope
- Plans, prices, trials, coupons. A subscription **per tenant**.
- Entitlements and feature gates: `tenant.can("seats", 10)` and limits checked in middleware.
- Seat-based and metered usage (record usage, report to the provider).
- Hosted checkout and customer portal only. **Card data never touches the app** (keeps PCI scope at SAQ-A).
- Webhooks: signature verification, idempotency (event-id store), ordering tolerance, replay command.
- Lifecycle hooks into tenancy: failed payment → grace period → `suspend` (uses the M2 suspend API) → reactivate on payment.
- Provider trait with adapters: **Stripe**, **Paddle**, **Lemon Squeezy**.

### Security requirements
- Webhook signature checked before parsing. Secrets only from env.
- Idempotent handlers (each event processed once even if delivered several times).
- Tenant lookup comes from **our** stored customer id mapping, never from webhook metadata alone.
- Tested in the testbed with provider test modes plus recorded webhook fixtures (new matrix cell: `billing`).

### Delivery
- Free tier: Stripe adapter, plans, subscriptions, webhooks, suspend on non-payment.
- Pro tier: metered usage, dunning emails, tax-inclusive invoices, multiple providers, revenue dashboard.

---

## 3. Gate before Track C

Start the platform only when **at least three** of these are true (the owner sets the final numbers):

- 500+ GitHub stars, or 5,000+ crates.io downloads per month
- 20+ known production apps using `tenantkit`
- 10+ paying Pro or support customers
- Repeated, unprompted requests for hosting

---

## 4. Track C: The platform

**Vision:** a place where developers deploy a Laravel Rust SaaS built on `tenantkit`, and the platform handles tenants, databases, domains, TLS, backups and billing, so they can focus on their product and make money.

### 4.1 Product pieces
- **Control plane:** accounts, apps, environments, deploys (container images), tenant fleet view, custom domains with automatic TLS, backups, logs and metrics.
- **Data plane:** managed Postgres (DB, schema or RLS per tenant), Redis, S3-compatible storage, queue workers. Tenants are created through `tenantkit` provisioning APIs.
- **Marketplace (later):** operators list their SaaS, and end users discover and subscribe.

Laravel Cloud also hosts Laravel Rust apps. The platform must differentiate on **multi-tenant SaaS operations** (tenant fleet, per-tenant billing, isolation guarantees), not on generic hosting.

### 4.2 Money flows on the platform
1. **Operators pay us:** a hosting subscription plus usage (tenants, storage, compute). Our own billing, through the MoR or Stripe Billing.
2. **End users pay operators:**
   - Option A: operators connect their own Stripe or Paddle account and we provide only the `tenantkit-billing` integration. This is simple, and the operator is the merchant.
   - Option B: **Stripe Connect** (Express or Custom accounts). The platform takes an `application_fee` per transaction. Stripe handles KYC and payouts. This adds marketplace obligations (onboarding, disputes, payout timing) and depends on which countries Stripe supports.
   - Start with A and add B when operators ask for it.

### 4.3 Legal and business prerequisites (before taking any money)
- A registered business entity in a country where the chosen payment providers support payouts. This decides whether Stripe direct is possible or an MoR is required.
- Terms of Service, Privacy Policy, Data Processing Agreement (GDPR), acceptable use policy, refund policy.
- For Track C: an SLA, incident process, data residency answers, and a security programme (SOC 2-style controls once revenue justifies it).

---

## 5. Order of work

| When | Do |
|---|---|
| v0.1 | Sponsors page, `SECURITY.md`, docs site with a "Sponsor" link |
| v0.3–v0.4 | Talk to early users. Validate which Pro add-ons they would pay for. Research a Laravel Rust Cashier equivalent. |
| v0.4–v0.5 | `tenantkit-billing` free tier (Stripe adapter), plus a testbed `billing` cell |
| v0.9–v1.0 | Business entity, MoR account, Pro licence store, first Pro add-on (admin dashboard) |
| Gate met | Platform discovery: interviews, a cost model, then a control-plane MVP |
