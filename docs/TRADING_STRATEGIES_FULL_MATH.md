# Encyclopedia of All Trading Strategies — Mathematics for Best-of-Best

**Purpose:** A single reference that merges the two canonical catalogs so a learning desk can rank **every possible strategy family** and always trade the **best-of-best**.

| Source | What it contributes |
|--------|---------------------|
| **Kakushadze & Serur** — *151 Trading Strategies* (SSRN:3247865) | 150+ named strategies, 550+ formulas, **19 asset classes** (options → infra) |
| **Perry J. Kaufman** — *Trading Systems and Methods*, 5th ed. (TSaM) | System construction: trend math, momentum/oscillators, seasonality, cycles, volume, spreads, day-trading, adaptive filters, testing, **risk, optimal \(f\), diversification** |

**How to use this file for best-of-best:** every named strategy below is a candidate **expert / arm**. Score them online (EV, Sharpe, calibration, capacity, cost), then allocate to the winner(s) only. Markets are non-stationary — no formula guarantees profit. Illegal cash practices appear in some catalogs for completeness and are **excluded from use**.

---

## Table of Contents

1. [Universal Notation & Strategy Definition](#1-universal-notation--strategy-definition)
2. [Best-of-Best Architecture (All Strategies → One Book)](#2-best-of-best-architecture-all-strategies--one-book)
3. [Part A — Kakushadze Asset-Class Catalog (151)](#3-part-a--kakushadze-asset-class-catalog-151)
4. [Part B — Kaufman Systems & Methods Catalog](#4-part-b--kaufman-systems--methods-catalog)
5. [Shared Mathematics Library](#5-shared-mathematics-library)
6. [Risk, Sizing, Testing, Portfolio](#6-risk-sizing-testing-portfolio)
7. [Master Index (Union of Both Books)](#7-master-index-union-of-both-books)
8. [Sources](#8-sources)

---

## 1. Universal Notation & Strategy Definition

**Definition (Kakushadze Intro):** A trading strategy is a set of instructions to achieve certain asset holdings by predefined times \(t_1,t_2,\ldots\) (holdings may be null). Objectives include profit, hedge, or risk management.

| Symbol | Meaning |
|--------|---------|
| \(S_t, P_t\) | Spot / price |
| \(F_t\) | Futures / forward |
| \(r_t, R_i(t)\) | Return |
| \(\sigma, \mathrm{ATR}\) | Vol / average true range |
| \(K, C, D, H\) | Strike; credit; debit; net \(H=D\) or \(-C\) |
| \(f_T\) | Option-package terminal payoff |
| \(w_i\) | Weight (asset or **alpha**) |
| \(M_n = P_t - P_{t-n}\) | Kaufman \(n\)-period momentum |
| \(\mathrm{ER}\) | Efficiency / fractal ratio (Kaufman adaptive) |

\[
dS=\mu S\,dt+\sigma S\,dW,\qquad
dz=\theta(\mu-z)\,dt+\sigma\,dW\quad(\mathrm{OU})
\]

\[
C=S_0 e^{-qT}\Phi(d_1)-Ke^{-rT}\Phi(d_2)
\]

---

## 2. Best-of-Best Architecture (All Strategies → One Book)

Goal: from the **union** of Kakushadze + Kaufman universes \(\mathcal{S}=\{s_1,\ldots,s_M\}\), pick holdings that maximize expected growth under risk/cost constraints.

### 2.1 Pipeline

```
Market data
   │
   ▼
┌──────────────────────────────────────────┐
│  STRATEGY FACTORY                        │
│  Kakushadze arms (asset-class strategies)│
│  + Kaufman arms (system families)        │
│  → each emits Signal / desired holdings  │
└──────────────────────────────────────────┘
   │
   ▼
┌──────────────────────────────────────────┐
│  COST & CAPACITY FILTER                  │
│  spread, slippage, ADV%, borrow, margin  │
└──────────────────────────────────────────┘
   │
   ▼
┌──────────────────────────────────────────┐
│  ONLINE SCORING (per arm / cell)         │
│  Bayes WR, EWMA PnL, EV, Sharpe, IR      │
│  calibration error, phantom what-ifs     │
└──────────────────────────────────────────┘
   │
   ▼
┌──────────────────────────────────────────┐
│  BEST-OF-BEST SELECTOR                   │
│  argmax score  OR  softmax ensemble      │
│  OR alpha-combo regression weights       │
└──────────────────────────────────────────┘
   │
   ▼
Risk sizing (vol-target / ATR / Kelly) → Execute / Shadow
```

### 2.2 Score for each strategy \(s\) on symbol/regime \(j\)

\[
\begin{aligned}
\mathrm{EV}_s &= \hat p_s G - (1-\hat p_s)L \\
\mathrm{score}_{s,j}
&= a\cdot\mathrm{EV}_s + b\cdot\mathrm{Sharpe}_s + c\cdot\mathrm{Calib}_s
- d\cdot\mathrm{Cost}_s - e\cdot\mathrm{Corr}(s,\mathrm{book})
\end{aligned}
\]

Hard gates: \(R=G/L\ge R_{\min}\), liquidity, max lot, max open.

### 2.3 Three selection modes

| Mode | Math | When |
|------|------|------|
| **Winner-take-all** | \(s^\*=\arg\max_s \mathrm{score}_{s,j}\) | Scalp desk / one open |
| **Softmax ensemble** | \(p_s\propto e^{\eta\,\mathrm{score}_s}\), \(w\propto p\) | Diversified book |
| **Alpha combo (Kakushadze §3.20)** | Residual regression weights on demeaned normalized alpha returns | Millions of faint alphas |

**Alpha-combo procedure (exact from SSRN):**

1. Realized alpha returns \(R_{is}\), \(i=1..N\) alphas, \(s=1..M+1\) times.  
2. Serially demean: \(X_{is}=R_{is}-\bar R_i\).  
3. \(\sigma_i^2=\frac1M\sum X_{is}^2\), \(Y_{is}=X_{is}/\sigma_i\).  
4. Keep first \(M\) cols; cross-sectionally demean → \(\Lambda_{is}\); keep \(M-1\) cols.  
5. Expected returns \(E_i\) (e.g. \(d\)-day MA), \(\tilde E_i=E_i/\sigma_i\).  
6. Residuals \(\tilde\varepsilon_i\) of regressing \(\tilde E\) on \(\Lambda\) (no intercept, unit weights).  
7. Weights \(w_i=\eta\,\tilde\varepsilon_i/\sigma_i\) with \(\sum_i|w_i|=1\).

### 2.4 Expert / multiplicative weights (online)

\[
w_{t+1}^{(s)}\propto w_t^{(s)}\exp(\eta\,u_t^{(s)})
\]

Use phantom (what-if) + real fills as \(u_t\). Cooldown / streak penalties as in a learning organism.

### 2.5 Exceptional switch (one-slot book)

Replace open trade only if challenger is near-certain **and** materially better:

\[
c\ge c^\*,\;\hat p\ge p^\*,\;\mathrm{EV}\ge\mathrm{EV}^\*,\;
\Delta\mathrm{score}\ge\delta^\*,\;\mathrm{mult}\ge m^\*
\]

---

## 3. Part A — Kakushadze Asset-Class Catalog (151)

Complete named roster from SSRN:3247865. Formulas summarized; full equation numbers refer to that manuscript.

### 3.A Options (~57) — payoff algebra

Outlook: **B** bull, **Be** bear, **N** neutral, **V±** long/short vol. \((x)^+=\max(x,0)\).

| # | Strategy | Construction / key math |
|---|----------|-------------------------|
| 1 | Covered call | Long stock + short call: \(f_T=S_T-S_0-(S_T-K)^++C\) |
| 2 | Covered put | Short stock + short put; \(L_{\max}\) unlimited |
| 3 | Protective put | Long stock + long put \(K\le S_0\) |
| 4 | Protective call | Short stock + long call \(K\ge S_0\) |
| 5–8 | Bull/Bear call/put verticals | Two strikes debit/credit spreads |
| 9–10 | Long/Short synthetic forward | Call−put same \(K\) ≈ forward |
| 11–12 | Long/Short combo (risk reversal) | OTM call vs OTM put |
| 13–16 | Bull/Bear call/put ladders | Three-strike verticals |
| 17–20 | Calendar / diagonal call & put | Same/diff \(K\), diff expiry |
| 21–26 | Long/Short straddle, strangle, guts | \(f_T=\lvert S_T-K\rvert-D\) (straddle) |
| 27–32 | Synthetic / covered short straddles & strangles | |
| 33–34 | Strap / Strip | 2C+1P / 2P+1C |
| 35–38 | Ratio backspreads & ratio spreads | Unequal contracts |
| 39–45 | Butterflies & iron butterflies | Body + wings; \(K\) ladder \(\kappa\) |
| 46–51 | Condors & iron condors | Wider body |
| 52 | Long box | Locked arb ≈ \((K_2-K_1)e^{-rT}-H\) |
| 53 | Collar | Stock + put − call |
| 54–57 | Seagulls (4) | 3-leg directional |

### 3.B Stocks

| Strategy | Mathematics |
|----------|-------------|
| **Price-momentum** | \(R_i^{\mathrm{cum}}=P_i(S)/P_i(S+T)-1\) (typ. \(T=12,S=1\)); long top / short bottom decile; \(w\propto 1\) or \(1/\sigma\) or \(1/\sigma^2\); \(\sum w=0,\sum\|w\|=1\) for DN |
| **Earnings-momentum** | \(\mathrm{SUE}_i=(E_i-\tilde E_i)/\sigma_i\) |
| **Value** | Sort Book/Price (or E/P, CF/P) |
| **Low-vol anomaly** | Long low \(\sigma\), short high \(\sigma\) |
| **Implied-vol change** | Long ↑call IV, short ↑put IV |
| **Multifactor** | Blend ranks \(s_i=\frac1F\sum_A s_{Ai}\) or capital \(I_A=w_A I\) |
| **Residual momentum** | Momentum on factor residual \(\varepsilon\) |
| **Pairs** | \(z=P_1-\beta P_2\); trade \(\lvert z-\mu\rvert>k\sigma\) |
| **Cluster MR** | Single / multi industry clusters |
| **Weighted-regression MR** | Trade regression residual |
| **Single / two / three MA** | Price vs SMA stack |
| **Support/Resistance, Channel** | Bounce / break |
| **M&A event** | Long target / short acquirer; deal spread |
| **KNN** | Predict from \(k\) nearest feature neighbors |
| **Stat-arb optimization** | \(\max w^\top\alpha-\lambda w^\top\Sigma w\) s.t. dollar/industry nets |
| **Market-making** | Quote around reservation; inventory \(q\) |
| **Alpha combos** | §2.3 residual weights over millions of alphas |

### 3.C ETFs

Sector momentum rotation · + MA filter · Dual-momentum rotation · Alpha rotation · \(R^2\) · Mean-reversion · Leveraged ETF pathing \(R\approx L r-\mathrm{fees}\) · Multi-asset trend

### 3.D Fixed Income

Bullets · Barbells · Ladders · Immunization (\(D_{\mathrm{asset}}=D_{\mathrm{liab}}\)) · DD-neutral / 50-50 / regression / maturity butterflies · Low-risk · Value · Carry · Roll-down · Flatteners/Steepeners · CDS basis · Swap-spread

\[
\frac{\Delta P}{P}\approx -D\Delta y+\tfrac12 C(\Delta y)^2,\qquad
\mathrm{Carry}\approx y-r_f+\mathrm{RollDown}
\]

### 3.E Indexes

Cash-and-carry (\(F^\*=Se^{(r-q)T}\)) · Dispersion (\(\sigma_I^2=\sum_{ij}w_iw_j\sigma_i\sigma_j\rho_{ij}\)) · Subset dispersion · Intraday ETF arb · Index vol targeting \(w=\sigma^\*/\hat\sigma\)

### 3.F Volatility

VIX futures basis · Vol carry two ETNs · Hedge short VXX with VIX futures · **VRP** \(\sigma_{\mathrm{imp}}^2-\mathbb{E}[\sigma_{\mathrm{real}}^2]\) (+ gamma hedge) · Skew / risk reversal · Variance swaps (log-strip of options)

### 3.G FX

MA + Hodrick–Prescott · Carry \(r\approx(i_h-i_l)+\Delta s\) · HML carry · Dollar carry · Momentum+carry combo · **Triangular arb** if \(S_{ab}S_{bc}\neq S_{ac}\) after costs · CIP: \(F=S(1+i_d)/(1+i_f)\)

### 3.H Commodities

Roll yields · Hedging pressure (COT) · Diversification sleeve · Value · Skewness premium · Pricing / convenience-yield models \(F=Se^{(r+u-y_c)T}\)

### 3.I Futures

Hedge \(h^*=\rho\sigma_S/\sigma_F\) · Cross-hedge · IR hedge · Calendar spread · Contrarian (± activity) · Trend following / TSMOM \(w\propto\mathrm{sign}(r_{t-L:t})\,\sigma^\*/\hat\sigma\)

### 3.J Structured / Convertibles / Tax / Misc / Distressed / RE / Cash / Crypto / Macro / Infra

CDO tranche carries & hedges · MBS OAS · Convertible arb (long bond, short \(\Delta\) equity) · Convertible OAS · Muni tax \(y_m\gtrless y_t(1-\tau)\) · Cross-border tax · Inflation swaps · TIPS–Treasury · Weather HDD/CDD · **Spark spread** \(P_{\mathrm{pwr}}-\mathrm{HR}\cdot P_{\mathrm{gas}}\) · Distressed buy/hold & active · Distress-risk puzzle · RE diversification / regional momentum / fix-and-flip · Liquidity mgmt · REPO · *(illegal cash schemes: exclude)* · Crypto **ANN** · Crypto **Naïve Bayes Bernoulli** sentiment · Macro momentum · Global inflation hedge · Global FI · Announcement surprise \(z=(a-e)/\sigma_e\) · Infrastructure DCF

---

## 4. Part B — Kaufman Systems & Methods Catalog

Kaufman organizes **how to build, adapt, test, and size** systems. Each family below is a best-of-best arm generator (many parameterisations → many experts).

### 4.1 Basic concepts (Ch.2)

Moments: \(\mu,\sigma^2\), skewness, kurtosis. Standardize risk/return. Probability of runs. Supply/demand framing.

### 4.2 Charting & chart systems (Ch.3–4)

Bar/candle patterns · Trendlines · One-day / continuation patterns · Accumulation/distribution · Dunnigan thrust · Nofri congestion · Outside/inside days · Pivot points · Action–reaction · **Channel breakout** · Moving channels · CCI · Wyckoff · Bulkowski pattern ranks

### 4.3 Event-driven trends (Ch.5)

Swing charts (swing filter) · **Point-and-figure** · **\(N\)-day breakout** (Donchian-style)

### 4.4 Regression (Ch.6)

Linear / nonlinear / multivariate · ARIMA · Regression slope as trend · Forecast error grows with horizon (prefer short forecast)

Autoregressive form:

\[
p_{t+1}=a_0+a_1 p_t+a_2 p_{t-1}+\cdots+\varepsilon
\]

### 4.5 Time-based trend calculations (Ch.7)

| Method | Formula |
|--------|---------|
| SMA | \(\bar P_n=\frac1n\sum_{i=0}^{n-1}P_{t-i}\) |
| WMA / LWMA | Front-loaded linear weights |
| EMA / exp. smoothing | \(E_t=E_{t-1}+k(P_t-E_{t-1})\), \(k=2/(n+1)\) |
| Geometric MA | Product form |
| Least-squares trend | Slope vs time; lag = cost of noise rejection |

### 4.6 Trend systems (Ch.8)

Buy/sell on MA cross · **Bands/channels** (ATR, %) · Single vs dual vs triple trends · Projected crossovers · Early exits · Robust period selection (favor slower in noisy markets)

**Noise measure (Kaufman):** high noise → slower trends; low noise → faster OK.

### 4.7 Momentum & oscillators (Ch.9)

| Tool | Math / rule |
|------|-------------|
| Raw momentum | \(M_n=P_t-P_{t-n}\) |
| % momentum | \(M\%=100(P_t/P_{t-n}-1)\) |
| Price−trend momentum | \(P_t-\mathrm{MA}_t\) |
| MACD | \(\mathrm{EMA}_{12}-\mathrm{EMA}_{26}\); signal \(\mathrm{EMA}_9\); hist = MACD−signal |
| RSI | \(100-100/(1+\mathrm{avgGain}/\mathrm{avgLoss})\) |
| Stochastic | \(\%K=100(C-L_n)/(H_n-L_n)\); %D smooth |
| Double-smoothed momentum | Momentum of smoothed price |
| Velocity / acceleration | 1st / 2nd differences |
| Divergence | Price HH + oscillator LH (and mirror) |

**Trend use of momentum:** sell when \(M\) crosses below 0 after being above (and vice versa).  
**High-momentum trading:** enter only extreme \(M\).

### 4.8 Seasonality & calendar (Ch.10)

Monthly/weekly seasonal averages · Extreme-year filters · Hirsch “Sell in May” style equity seasonality · Futures crop/energy calendars

### 4.9 Cycles (Ch.11)

Trigonometric regression · Maximum entropy · Cycle channel index · Phasing · Kondratieff (long) as context only

### 4.10 Volume, OI, breadth (Ch.12)

OBV · Volume oscillator · Advance/decline · Tick · TRIN · Market Facilitation Index · Intraday tick-volume U-shape · Filter low volume

### 4.11 Spreads & arbitrage (Ch.13)

Intramarket futures spreads · Carrying charges · Stock pairs/spreads · Cash-and-carry · **FX carry** · Intermarket spreads · Crack/crush/spark-style product spreads

### 4.12 Behavioral (Ch.14)

News impulse · Event trading · **Commitment of Traders** · Contrary opinion · Fibonacci ratios · Elliott Wave · Gann · *(Astrology: catalogued, not recommended as science)*

### 4.13 Pattern recognition & day trading (Ch.15–16)

Open gaps · Weekday/weekend reversals · Time-of-day · **Opening range breakout (ORB)** · Intraday breakouts · Intraday shocks · Cost dominance: only trade if edge > round-trip

### 4.14 Adaptive techniques (Ch.17) — critical for best-of-best

**Efficiency Ratio (fractal efficiency):**

\[
\mathrm{ER}_t=\frac{\lvert P_t-P_{t-n}\rvert}{\sum_{i=1}^{n}\lvert P_{t-i+1}-P_{t-i}\rvert}\in[0,1]
\]

**Kaufman Adaptive Moving Average (KAMA):**

\[
\begin{aligned}
\mathrm{sc}_t &= [\mathrm{ER}_t(\mathrm{fast}-\mathrm{slow})+\mathrm{slow}]^2 \\
\mathrm{KAMA}_t &= \mathrm{KAMA}_{t-1}+\mathrm{sc}_t(P_t-\mathrm{KAMA}_{t-1})
\end{aligned}
\]

Defaults often: \(n=10\), fast \(\approx 2/(2+1)\), slow \(\approx 2/(30+1)\).

Also: VIDYA · Adaptive correlation · MESA MAMA/FAMA · Adaptive RSI / breakout.

**Best-of-best link:** high ER → allow fast trend arms; low ER → favor MR / slow trend / stand aside.

### 4.15 Price distribution & Market Profile (Ch.18)

Steidlmayer Market Profile · Value area / POC · Kurtosis systems · Distribution to anticipate S/R

### 4.16 Multiple time frames (Ch.19)

Elder **triple screen** · Krausz multiple TF · Pring KST · Higher TF sets bias; lower TF times entry

### 4.17 Advanced (Ch.20)

Volatility targeting & filters · Liquidity screens · Trends + interest-rate carry · Expert systems · Fuzzy logic · Fractals/chaos/entropy · Neural nets · Genetic algorithms · Hedge-fund replication

### 4.18 System testing (Ch.21) — mandatory before promotion

Out-of-sample / walk-forward · Avoid overfitting (too many params) · Robustness across markets · Price-shock stress · Compare two systems on equal risk · “Profit from the worst results” as stress insight · Retest as regimes change

### 4.19 Practical & risk (Ch.22–23)

**Common-sense risk (Kaufman):** ≤5% capital per trade; know exit; cut losers first; don’t meet margin calls; consistency with philosophy.

**ATR stops / targets:**

\[
\mathrm{TR}=\max(H-L,\lvert H-C_{\mathrm{prev}}\rvert,\lvert L-C_{\mathrm{prev}}\rvert),\quad
\mathrm{ATR}=\mathrm{MA}(\mathrm{TR})
\]

Stop examples: \(k\cdot\mathrm{ATR}\) from entry or from extreme; DDEV \(=\mathrm{ATR}+f\cdot\mathrm{STDEV}(\mathrm{TR})\).

**Position sizing by risk:**

\[
Q=\frac{\mathrm{Risk\$}}{k\cdot\mathrm{ATR}\cdot\mathrm{PointValue}}
\]

**Optimal \(f\) (growth sizing):** maximize expected log wealth; fractional \(f\) in practice.

**VaR (multi-asset sketch):**

\[
\sigma_p^2=\sum_i w_i^2\sigma_i^2+2\sum_{i<j}w_iw_j\rho_{ij}\sigma_i\sigma_j
\]

### 4.20 Diversification & allocation (Ch.24)

Equal weight · Risk parity · Classic mean-variance · Solver-based optimal portfolios · Correlation regime change · Hierarchy of systems then markets

**Efficient frontier:** rational pick = higher return for given risk (up-left). Tangency from risk-free rate = max return/risk.

---

## 5. Shared Mathematics Library

### 5.1 Survival / path odds (scalp-style)

\[
z=2.4\,d_{TP}-2.8\,d_{SL}+c_\mu\mu_{\mathrm{align}},\qquad
\hat p=\sigma(z)=\frac{1}{1+e^{-z}}
\]

### 5.2 Bayesian cell win rate

\[
\hat p_{\mathrm{Bayes}}=\frac{W+n_0 p_0}{N+n_0}
\]

### 5.3 Vol targeting / TSMOM

\[
w_t=\mathrm{clip}\!\left(\frac{\sigma^\*}{\hat\sigma_t},w_{\min},w_{\max}\right)\mathrm{sign}(s_t)
\]

### 5.4 Pairs / OU half-life

\[
\hat\theta=-\ln(1+\hat\phi),\qquad t_{1/2}=\ln 2/\hat\theta
\]

### 5.5 Kelly

\[
f^*=p-\frac{1-p}{b},\qquad f=\kappa f^*\;(\kappa\le 0.5)
\]

---

## 6. Risk, Sizing, Testing, Portfolio

| Layer | Rule |
|-------|------|
| Strategy gate | Edge after costs; Kaufman Ch.21 robust |
| Trade risk | ATR or % stop; ≤ few % equity |
| Book risk | Corr penalty in score; max open / gross |
| Selection | Best-of-best §2 |
| Promotion path | Shadow → phantom EV check → paper → small live |
| Kill switches | Daily loss, DD max, cell cooldown |

---

## 7. Master Index (Union of Both Books)

### From Kakushadze (named strategies)

**Options:** Covered Call/Put · Protective Put/Call · Verticals · Synthetics · Combos · Ladders · Calendars · Diagonals · Straddle/Strangle/Guts · Synthetics/Covered short vol · Strap/Strip · Ratio/Backspreads · Butterflies · Iron Butterfly · Condors · Iron Condor · Box · Collar · Seagulls  

**Stocks:** Price/Earnings Momentum · Value · Low-Vol · IV change · Multifactor · Residual Mom · Pairs · Cluster MR · MA×3 · S/R · Channel · M&A · KNN · Stat-Arb Opt · MM · Alpha Combos  

**ETFs / FI / Index / Vol / FX / Cmdty / Fut / Struct / Conv / Tax / Misc / Distress / RE / Cash / Crypto / Macro / Infra:** full §3.C–3.J list  

### From Kaufman (system families → infinitely many experts)

Chart patterns · Dunnigan · Channel/N-day breakout · PnF · Swing · Regression/ARIMA · SMA/EMA/WMA · Dual/triple MA · Bands · Momentum/MACD/RSI/Stoch · Seasonality · Cycles · Volume/breadth · Spreads/arb · COT/contrary · Fib/Elliott · Gaps/ORB/day-trade · **KAMA/ER/VIDYA/MAMA** · Market Profile · Triple screen · Vol filters · NNs/GAs · Walk-forward tested systems · ATR risk · Optimal \(f\) · Diversified portfolios  

### Practical scalp-desk shortlist (subset of universe)

Impulse/momentum · Twin-tick · Micro-breakout · Spread-compress · Range-fade · Vol-squeeze · Liquidity-poke · Session-drift · Asset specialists (metal/FX sync/crypto) · ORB · KAMA regime gate · ATR stops · Phantom learning · Winner-take-all best-of-best  

---

## 8. Sources

1. Kakushadze, Z. & Serur, J.A. (2018). *151 Trading Strategies*. SSRN:3247865 (`C:\Users\16139\Downloads\ssrn-3247865.pdf`).  
2. Kaufman, P.J. (2013). *Trading Systems and Methods*, 5th Edition. Wiley (`C:\Users\16139\Downloads\TSaM.pdf`).  
3. Kakushadze (2016). *101 Formulaic Alphas*.  
4. Jegadeesh & Titman (1993); Moskowitz, Ooi & Pedersen (2012); Asness, Moskowitz & Pedersen (2013).  
5. Avellaneda & Stoikov (2008); Kelly (1956); Markowitz (1952).

---

**End.**

This document is the **merged strategy universe** for best-of-best: Part A = what to trade across asset classes (Kakushadze); Part B = how to build, adapt, test, and size systems (Kaufman); Section 2 = how to pick the single best (or combo) online.
