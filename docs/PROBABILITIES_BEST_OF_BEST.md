# Probabilities & Best-of-Best Selection — A Trading Reference

**Purpose.** One best-of-best reference for *how probabilities work in trading decisions*, *how to find calibrated probabilities*, and *how to select the highest-quality opportunity among competing strategies/signals* using quantitative + philosophical probability frameworks.

**Companion.** Strategy formulas and named families: [`TRADING_STRATEGIES_FULL_MATH.md`](./TRADING_STRATEGIES_FULL_MATH.md) (ensemble / Kelly / online-learning sections there pair with this document).

**Disclaimer.** Markets are **non-stationary**. No probability estimate, Kelly fraction, or selection rule guarantees profit. Past calibration does not imply future calibration. This document is educational mathematics and decision design — not investment advice. Illegal cash practices, market manipulation, spoofing, and unauthorized access are **out of scope** and excluded from use.

**Optional desk note.** A scalp desk can plug the same scoring pipeline into live selection (`calibrated p̂`, `EV`, edge multipliers, exceptional switch). Concepts here are universal; desk-specific hooks are noted only where useful.

---

## Table of Contents

1. [Title, purpose, disclaimer](#probabilities--best-of-best-selection--a-trading-reference)
2. [Two kinds of uncertainty](#2-two-kinds-of-uncertainty)
3. [Probability foundations for trading](#3-probability-foundations-for-trading)
4. [Estimating & updating trade probabilities](#4-estimating--updating-trade-probabilities)
5. [Edge mathematics](#5-edge-mathematics)
6. [Kelly & capital allocation](#6-kelly--capital-allocation)
7. [Online strategy families as probability learners](#7-online-strategy-families-as-probability-learners)
8. [Best-of-best selection algorithm](#8-best-of-best-selection-algorithm)
9. [Regime switching](#9-regime-switching)
10. [Backtest honesty](#10-backtest-honesty)
11. [Cognitive traps](#11-cognitive-traps)
12. [Decision-chain blueprint](#12-decision-chain-blueprint)
13. [Worked formulas & examples](#13-worked-formulas--examples)
14. [Master checklist](#14-master-checklist)
15. [Sources / further reading](#15-sources--further-reading)

---

## 2. Two Kinds of Uncertainty

Decision science (e.g. Savchuk-style framing under uncertainty) separates:

| Kind | Meaning | Trading example | What improves it |
|------|---------|-----------------|------------------|
| **Aleatoric** | Irreducible randomness in the data-generating process | Tick noise; random walk increments; binary win/loss given fair odds | Diversification, smaller size, longer horizon, better risk constraints |
| **Epistemic** | Uncertainty from *ignorance* — wrong model, short sample, biased labels | Unknown true win rate; misspecified regime; overfit backtest edge | More data, Bayesian updating, calibration, purged CV, model ensembles |

**Why both matter.**

- Treating all uncertainty as aleatoric → you “size for luck” but never improve the *estimate*.
- Treating all uncertainty as epistemic → you keep researching forever and never trade.
- Good trading systems **reduce epistemic uncertainty** (calibration, Bayes, honesty about overfitting) while **pricing aleatoric risk** (Kelly/fractional Kelly, stop geometry, survival probability).

**Value chain of decisions** (observe → model → decide → act → learn):

```
World (aleatoric) → Sensors/features → Probabilistic model (epistemic) → Utility/sizing → Action → Outcome → Posterior
```

Narrative and quantitative layers both belong: a story without a distribution is overconfidence; a distribution without a decision utility is unused math.

**Plural perspectives** (Chernoff & Sriraman, *Probabilistic Thinking*): mathematics/philosophy, cognitive psychology, stochastic processes, and education all describe the same object from different angles. Traders need the math *and* the bias literature — calibration fails when cognition hijacks the posterior.

---

## 3. Probability Foundations for Trading

### 3.1 Kolmogorov axioms (operational form)

For an event space \(\Omega\) and probability \(P\):

1. \(P(A) \ge 0\) for all events \(A\)
2. \(P(\Omega) = 1\)
3. For countable disjoint \(A_i\): \(P(\bigcup_i A_i) = \sum_i P(A_i)\)

**Trading translation.** “Win,” “hit TP before SL,” “regime = trend” must be well-defined events. Vague labels (“looks good”) are not probabilities.

### 3.2 Random variables & expectation

If \(X\) is PnL of a trade:

\[
\mathbb{E}[X] = \sum_x x\, P(X=x)
\qquad\text{(discrete)}
\]

For a binary scalp with gain \(G\) and loss \(L\) at probability \(p = P(\text{win})\):

\[
\mathrm{EV} = p\,G - (1-p)\,L
\]

### 3.3 Conditional probability & independence

\[
P(A\mid B) = \frac{P(A\cap B)}{P(B)}, \quad P(B)>0
\]

Strategies are rarely independent. Conditional independence given a regime \(R=r\) is often a better assumption:

\[
P(\text{sig}_1,\text{sig}_2\mid R=r) \approx P(\text{sig}_1\mid R=r)\,P(\text{sig}_2\mid R=r)
\]

### 3.4 Bayes’ theorem

\[
P(H\mid D) = \frac{P(D\mid H)\,P(H)}{P(D)}
\]

- \(H\): hypothesis (“strategy \(i\) has positive edge,” “regime is mean-reverting”)
- \(D\): data (wins/losses, returns, microstructure features)
- Prior \(P(H)\) encodes base rates; likelihood \(P(D\mid H)\) encodes the model; posterior updates beliefs.

**Nelson-style quant thinking:** treat every trading assumption as a hypothesis with a prior; update with evidence; allocate capital with growth-optimal (Kelly) math under the *current* posterior — not under a frozen backtest number.

### 3.5 Martingales (honesty check)

A process \(M_t\) is a martingale if \(\mathbb{E}[M_{t+1}\mid\mathcal{F}_t] = M_t\).

If your *marked wealth after costs* is a martingale, you have **no edge**. Claiming \(p>0.5\) while wealth is a martingale is a modeling error or selection bias.

### 3.6 Stochastic building blocks used later

| Model | Role |
|-------|------|
| **Ornstein–Uhlenbeck (OU)** | Mean-reversion: \(dX_t = \kappa(\mu-X_t)\,dt + \sigma\,dW_t\) |
| **HMM / regime-switching** | Latent state \(S_t\in\{1,\ldots,K\}\) with transition matrix \(A\); emissions drive returns or win rates |
| **Bernoulli / Beta-Binomial** | Binary TP/SL outcomes with conjugate Bayesian update |

---

## 4. Estimating & Updating Trade Probabilities

### 4.1 Frequentist point estimate

After \(n\) i.i.d. trades with \(w\) wins:

\[
\hat{p}_{\mathrm{MLE}} = \frac{w}{n}
\]

Wilson / Clopper–Pearson intervals for uncertainty. Problem: small \(n\), non-i.i.d., regime drift.

### 4.2 Bayesian Beta–Binomial (conjugate)

Prior: \(p \sim \mathrm{Beta}(\alpha_0,\beta_0)\). After \(w\) wins and \(\ell\) losses:

\[
p\mid\text{data} \sim \mathrm{Beta}(\alpha_0+w,\ \beta_0+\ell)
\]

Posterior mean (predictive win probability):

\[
\hat{p}_{\mathrm{Bayes}} = \frac{\alpha_0 + w}{\alpha_0 + \beta_0 + w + \ell}
\]

**Pseudocount prior** (desk-aligned form):

\[
\hat{p} = \frac{w + n_0\,p_0}{n + n_0}
\]

where \(n_0\) = prior strength in “pseudo-trades,” \(p_0\) = prior win rate (often \(0.5\) or a conservative base rate).

**Implementation logic:** start with skeptical prior; let evidence move \(\hat{p}\); never let one lucky streak dominate unless \(n\) is large.

### 4.3 EWMA (adaptive frequentist)

For outcome \(y_t\in\{0,1\}\) (or continuous EV):

\[
\hat{p}_t = (1-\lambda)\,\hat{p}_{t-1} + \lambda\, y_t
\]

Higher \(\lambda\) → faster adaptation, noisier estimate. Pair with Bayesian floor so \(\hat{p}\) cannot jump on 1–2 observations.

### 4.4 Calibration

A probability \(\hat{p}\) is **calibrated** if among all cases where you predicted \(\hat{p}\approx q\), the empirical frequency is \(\approx q\):

\[
P(Y=1\mid \hat{p}=q) \approx q
\]

**Reliability diagram:** bin predictions; plot predicted vs empirical frequency.

**Calibration error (ECE):**

\[
\mathrm{ECE} = \sum_{b=1}^{B} \frac{|I_b|}{N}\,\big|\bar{y}_b - \bar{\hat{p}}_b\big|
\]

**Isotonic / Platt scaling:** map raw scores → calibrated probabilities on a holdout or time-forward set. Never calibrate on the same sample used to invent the strategy.

### 4.5 Proper scoring rules

Use scores that are maximized in expectation only by the true distribution:

| Score | Formula (binary) | Notes |
|-------|------------------|-------|
| **Log score** | \(y\log\hat{p}+(1-y)\log(1-\hat{p})\) | Harsh on confident wrong calls |
| **Brier score** | \((\hat{p}-y)^2\) | Decomposes into reliability / resolution / uncertainty |

Lower Brier is better. Track rolling Brier by strategy × symbol × regime.

### 4.6 Ensemble probability

Given \(M\) models with calibrated \(\hat{p}_m\) and weights \(w_m\ge 0\), \(\sum w_m=1\):

\[
\hat{p}_{\mathrm{ens}} = \sum_{m=1}^{M} w_m\,\hat{p}_m
\]

Weights from: inverse Brier, multiplicative-weights / Hedge, posterior model probabilities, or bandit allocation (§8).

### 4.7 Path geometry → survival probability (scalp-native)

For TP/SL geometry, a logistic “survive-to-TP” score can encode distance-to-target, distance-to-stop, and momentum alignment:

\[
z = a\cdot d_{\mathrm{TP}} - b\cdot d_{\mathrm{SL}} + c\cdot m_{\mathrm{align}},
\qquad
\hat{p}_{\mathrm{surv}} = \sigma(z) = \frac{1}{1+e^{-z}}
\]

This is a **model**, not truth. Calibrate \(\hat{p}_{\mathrm{surv}}\) against realized TP-before-SL frequency. Desk code often uses a similar logistic form for `survive_probability`; treat it as one expert in the ensemble.

---

## 5. Edge Mathematics

### 5.1 Expected value

\[
\mathrm{EV} = p\,G - (1-p)\,L
\]

Break-even win rate:

\[
p_{\mathrm{BE}} = \frac{L}{G+L}
\]

Edge exists iff \(p > p_{\mathrm{BE}}\) (after costs). Always net \(G,L\) of commission/slippage.

### 5.2 Odds form

\[
\mathrm{odds} = \frac{p}{1-p},
\qquad
\mathrm{edge\ ratio} = \frac{p\,G}{(1-p)\,L}
\]

Trade when edge ratio \(> 1\) *and* probability is calibrated.

### 5.3 Confidence ≠ probability

| Term | Meaning |
|------|---------|
| **Probability** \(p\) | Calibrated \(P(\text{favorable outcome})\) |
| **Confidence** | Model self-certainty / score margin / feature strength — **not** automatically calibrated |

Never size with raw confidence. Map confidence → probability via calibration, or use confidence only as a *gate* (e.g. exceptional switch requires high confidence *and* high \(\hat{p}\) *and* positive EV).

### 5.4 Survival framing

\[
\mathrm{EV}_{\mathrm{surv}} = \hat{p}_{\mathrm{surv}}\,G - (1-\hat{p}_{\mathrm{surv}})\,L
\]

Useful when the binary event is “hit TP before SL within horizon,” which matches many scalp payoffs.

### 5.5 Edge multiplier (online trust)

Let \(\hat{p}\) and realized EWMA of PnL/EV produce a weight \(w\in[w_{\min},w_{\max}]\). Define:

\[
\mathrm{edge\_mult} = \mathrm{clip}(w,\ w_{\min},\ w_{\max})
\]

Effective probability or score:

\[
\hat{p}_{\mathrm{eff}} = \hat{p}\cdot \mathrm{edge\_mult}
\quad\text{or}\quad
\mathrm{score}_{\mathrm{eff}} = \mathrm{score}\cdot \mathrm{edge\_mult}
\]

This is a practical Bayesian-ish shrinkage: strategies that underperform lose allocation without hard deletion.

---

## 6. Kelly & Capital Allocation

### 6.1 Binary Kelly (known \(p\))

Bet fraction of bankroll:

\[
f^* = \frac{p}{L} - \frac{1-p}{G}
\qquad\text{(gains/losses as fractions of stake; for even money \(G=L=1\): \(f^*=2p-1\))}
\]

More generally, maximize \(\mathbb{E}[\log(1+f\,R)]\).

### 6.2 Full Kelly: growth vs pain

Results consistent with Thorp / Kelly literature and practical implementations:

- Full Kelly maximizes long-run asymptotic growth rate under correct \(p\).
- Full Kelly has **large short-term variance** and deep drawdowns.
- Estimation error in \(p\) makes full Kelly especially dangerous (you overbet when \(\hat{p}>p\)).

### 6.3 Fractional Kelly

\[
f = k\,f^*,\qquad k\in(0.1,\ 0.5]\ \text{common}
\]

Half-Kelly (\(k=0.5\)) often retains a large fraction of growth with far less drawdown in simulations (Thorp-style medium-term simulations; Frontiers practical Kelly studies).

### 6.4 Parameter uncertainty → shrink \(k\)

When \(p\) is estimated from \(N\) backtest trades and edge strength relates to \(k_{\mathrm{edge}}\) (e.g. excess over break-even), Monte Carlo studies of fractional Kelly under uncertainty suggest the **evidence score**

\[
S = N\,k_{\mathrm{edge}}^2
\]

and a shrinkage of the form \(S/(S+1)\) toward safer fractions. Practical rule of thumb from such work: you need on the order of \(\sim 0.7/k_{\mathrm{edge}}^2\) trades before half-Kelly is justified. Until then, use smaller \(k\).

### 6.5 Lookbacks & rebalancing

Practical Kelly portfolio papers (e.g. Frontiers *Practical Implementation of the Kelly Criterion*, 2020) emphasize:

- Rolling lookback for means/covariances (window length is a first-order hyperparameter).
- Rebalancing frequency interacts with estimation noise and costs.
- Monte Carlo: full Kelly beats alternatives *when the DGP is known*; with estimated parameters, fractional + regime filters win on risk-adjusted survival.

Control-theoretic Kelly work also notes: higher rebalancing frequency is **not** always better even without costs if a dominant asset exists.

### 6.6 Multi-asset Kelly (intuition)

Maximize \(\mathbb{E}\log(1+w^\top r)\) subject to constraints (no leverage / no short as needed). Solution concentrates more than Markowitz tangent portfolios — higher expected growth, higher variance, less diversification. For trading desks: **cap leverage**, use fractional multi-Kelly, and penalize correlated strategies (see §8 correlation penalty).

### 6.7 Variance cost of full Kelly

Approximate: if wealth paths under full Kelly have ruin-like drawdowns with non-negligible probability under misspecification, utility with finite risk aversion prefers \(k<1\). Operationally:

\[
f_{\mathrm{trade}} = k\cdot f^*(\hat{p})\,;\quad
k = k_0\cdot (1-\mathrm{ECE})\cdot (1-\widehat{\mathrm{PBO}})
\]

i.e. shrink size when calibration is poor or backtest overfitting risk is high.

---

## 7. Online Strategy Families as Probability Learners

Taxonomy follows the online portfolio selection survey literature (Li & Hoi; NYU Stern-style evaluations of online quantitative trading strategies):

### 7.1 Follow-the-Winner (FtW / momentum)

Increase weight on recent outperformers.

Examples: Exponential Gradient (EG), Follow-the-Leader (FTL), Follow-the-Regularized-Leader (FTRL).

**Probability view:** posterior mass shifts toward experts with high recent likelihood (multiplicative weights).

### 7.2 Follow-the-Loser (FtL / mean-reversion)

Rotate toward recent underperformers / anti-correlated assets.

Examples: PAMR, CWMR, OLMAR, RMR, Anti-Correlation.

**Probability view:** assumes mean-reverting returns; updates a belief that deviations reverse.

### 7.3 Pattern matching

Find historical “neighbors” of the current price-relative window; forecast the next relative return from those neighbors (histogram / kernel / nearest-neighbor).

**Probability view:** nonparametric conditional distribution \(\hat{P}(r_{t+1}\mid\text{context})\).

### 7.4 Meta-learning / ensembles

Aggregate base experts with Aggregation Algorithm (Vovk), Online Gradient/Newton updates, Fast Universalization, Follow-the-Leading-History.

**Probability view:** maintain a distribution over strategies; update with exponential weighting on wealth or log-score — this *is* best-of-best in sequential form.

### 7.5 Multiplicative weights / Hedge

Expert \(i\) has weight \(w_{i,t}\). After loss \(\ell_{i,t}\):

\[
w_{i,t+1} = w_{i,t}\,\exp(-\eta\,\ell_{i,t}),
\qquad
\pi_{i,t} = \frac{w_{i,t}}{\sum_j w_{j,t}}
\]

Regret bounds justify why ensembles beat sticking to one fixed strategy in adversarial / non-stationary settings.

### 7.6 Thompson sampling / bandits for strategy selection

Maintain posterior over each strategy’s mean reward (e.g. Beta for binary, Gaussian for continuous).

Each period: sample \(\theta_i\sim\mathrm{posterior}_i\), pick \(i^*=\arg\max_i\theta_i\) (or soft-allocate).

Balances exploration/exploitation — essential when epistemic uncertainty about which strategy is best remains high.

---

## 8. Best-of-Best Selection Algorithm

Concrete pipeline a system can implement. Goal: among candidates \(\{1,\ldots,N\}\) (strategies or signals), allocate to the **best calibrated opportunities**, not the loudest backtest.

### 8.1 Inputs per candidate \(i\)

| Symbol | Meaning |
|--------|---------|
| \(\hat{p}_i\) | Calibrated win / survive probability |
| \(G_i, L_i\) | Net gain / loss ($) |
| \(\mathrm{EV}_i\) | \(p_i G_i-(1-p_i)L_i\) |
| \(\mathrm{SR}_i\) / \(\mathrm{IR}_i\) | Sharpe or information ratio (OOS or walk-forward) |
| \(\mathrm{ECE}_i\) | Calibration error |
| \(\widehat{\mathrm{PBO}}_i\) or family-level PBO | Overfit risk |
| \(\rho_{ij}\) | Correlation of returns / signals |
| \(c_i\) | Optional raw confidence (uncalibrated) |

### 8.2 Composite quality score

\[
\begin{aligned}
Q_i &= 
\underbrace{\mathrm{EV}_i}_{\text{edge}}
\cdot
\underbrace{(1-\mathrm{ECE}_i)}_{\text{trust}}
\cdot
\underbrace{\max(0,\ \mathrm{DSR}_i\ \mathrm{or}\ \Phi(\mathrm{SR}_i))}_{\text{risk-adjusted honesty}}
\cdot
\underbrace{(1-\widehat{\mathrm{PBO}}_i)}_{\text{anti-overfit}}
\cdot
\underbrace{\mathrm{edge\_mult}_i}_{\text{online posterior}}
\end{aligned}
\]

Alternative additive log-score form (more stable numerically):

\[
\log Q_i = \alpha\log(1+\mathrm{EV}_i^+)
+ \beta\log(1+\mathrm{SR}_i^+)
- \gamma\,\mathrm{ECE}_i
- \delta\,\widehat{\mathrm{PBO}}_i
+ \varepsilon\log\mathrm{edge\_mult}_i
\]

with \(\mathrm{EV}_i^+=\max(\mathrm{EV}_i,0)\), etc. Tune \((\alpha,\beta,\gamma,\delta,\varepsilon)\) on walk-forward utility, not in-sample PnL.

### 8.3 Correlation penalty (diversified best-of-best)

If allocating a weight vector \(\pi\):

\[
\mathrm{Pen}(\pi) = \lambda_\rho\,\pi^\top \hat{\Sigma}\,\pi
\qquad\text{or for discrete pick:}
\]

\[
Q_i^{\mathrm{adj}} = Q_i \Big/ \Big(1 + \kappa\sum_{j\in\mathrm{open}}|\rho_{ij}|\Big)
\]

Prefer the high-\(Q\) candidate that is **less correlated** with already-open risk.

### 8.4 Softmax allocation

Temperature \(\tau>0\):

\[
\pi_i = \frac{\exp(Q_i/\tau)}{\sum_j\exp(Q_j/\tau)}
\]

- Small \(\tau\): winner-take-most (aggressive best-of-best).
- Large \(\tau\): exploratory ensemble.

### 8.5 Multiplicative-weights update after outcomes

Loss \(\ell_i = -\mathrm{PnL}_i\) or Brier:

\[
w_i \leftarrow w_i\exp(-\eta\,\ell_i),\quad
\pi_i = w_i/\sum w
\]

### 8.6 Bandit / Thompson layer

For each strategy, maintain \(\mathrm{Beta}(\alpha_i,\beta_i)\) on win rate or Gaussian on EV. Sample and rank by sampled EV. Use for **exploration** when ECE is high or sample count is low.

### 8.7 Exceptional switch (conceptual)

Switch from open position \(o\) to challenger \(c\) only if near-certain dominance:

\[
\begin{aligned}
&\hat{p}_c \ge p_{\min},\quad
\mathrm{EV}_c \ge \mathrm{EV}_{\min},\quad
c_c \ge c_{\min},\\
&Q_c - Q_o \ge \Delta_{\min},\quad
\mathrm{edge\_mult}_c \ge m_{\min},\\
&\text{and }(\text{open weak}\ \lor\ \Delta Q\ \text{very large}).
\end{aligned}
\]

“Open weak” ≈ low survive prob or negative unrealized PnL. This is **best-of-best with switching costs**: avoid churn unless the challenger clears a high bar.

### 8.8 End-to-end selection pseudocode

```
for each candidate i in pool:
    p_hat[i]  = calibrate(raw_score[i], regime)
    EV[i]     = p_hat[i]*G[i] - (1-p_hat[i])*L[i]
    Q[i]      = score(EV, SR, ECE, PBO, edge_mult, corr_penalty)
filter: keep i where EV[i]>0 and p_hat[i]>p_BE and ECE[i]<ece_max
allocate: pi = softmax(Q / tau)   # or Thompson sample
size:     f_i = fractional_kelly(p_hat[i], G, L) * k_shrink(N, ECE, PBO)
if open position and challenger passes exceptional_switch(Q, p, EV, conf):
    close open; open challenger
after outcome (and phantoms):
    update Beta / EWMA / edge_mult / Brier; Hedge update on weights
```

**Phantom / what-if learning:** track skipped proposals to TP/SL as soft outcomes (down-weighted). Updates epistemic beliefs without requiring every idea to be traded — critical for best-of-best when you only take the top of the stack.

---

## 9. Regime Switching

### 9.1 Why regimes destroy naive probabilities

A pooled \(\hat{p}\) averages trend and chop. The same RSI mean-reversion signal can have \(p=0.58\) in regime A and \(p=0.46\) in regime B. Best-of-best must be **conditional**.

### 9.2 HMM sketch

Latent regime \(S_t\in\{1,\ldots,K\}\), transitions \(A_{jk}=P(S_{t+1}=k\mid S_t=j)\), emissions \(P(x_t\mid S_t)\).

Filtered belief:

\[
\pi_t(k) = P(S_t=k\mid x_{1:t})
\]

Conditional strategy probability:

\[
\hat{p}_i = \sum_{k=1}^{K} \pi_t(k)\,\hat{p}_{i\mid k}
\]

### 9.3 Practical regime detectors (when full HMM is heavy)

- Volatility regimes (realized vol vs median)
- Trend filter (ADX / slope of MA)
- OU half-life of residual (short → MR-friendly)
- Session / liquidity clocks

### 9.4 Reweight strategies by regime

\[
Q_i^{\mathrm{reg}} = \sum_k \pi_t(k)\, Q_{i\mid k}
\]

FtW experts up-weighted in trend regimes; FtL / MR experts in high-mean-reversion regimes; pattern matchers when context density is high.

### 9.5 Nelson-style Bayesian regime update

Prior over regimes → likelihood from recent returns → posterior \(\pi_t\) → Kelly/sizing under mixture predictive distribution, not a single point regime guess.

---

## 10. Backtest Honesty

Without honesty, “best probability” is the **best in-sample fiction**.

### 10.1 Probability of Backtest Overfitting (PBO)

Bailey, Borwein, López de Prado & Zhu (framework widely cited via Bailey & López de Prado line of work; CSCV implementation):

1. Form a \(T\times N\) matrix of strategy returns ( \(N\) candidates).
2. Split time into \(S\) contiguous blocks.
3. For each combinatorially symmetric split into IS / OOS halves (CSCV):
   - Pick IS winner \(n^*\).
   - Measure its relative OOS rank \(\omega\).
4. PBO ≈ fraction of splits where the IS winner ranks **at or below the OOS median**.

Interpretation:

- \(\mathrm{PBO}\approx 0\): selection procedure tends to pick strategies that remain good OOS.
- \(\mathrm{PBO}\approx 0.5\): selection ≈ noise.
- \(\mathrm{PBO}\to 1\): IS “best” is systematically mediocre/poor OOS.

Use PBO as (i) a reject threshold, (ii) a Bayesian prior on model validity, (iii) a weight \((1-\mathrm{PBO})\) in ensemble capital.

### 10.2 Deflated Sharpe Ratio (DSR)

Bailey & López de Prado: adjust observed Sharpe for **multiple testing** and **non-normality** (skewness, kurtosis). DSR is a probability that the true Sharpe exceeds the multiple-testing benchmark \(SR^*\). Common evidence bar: DSR \(> 0.95\).

Rough intuition: even a Sharpe of 1.0 can be insignificant after a handful of independent trials.

### 10.3 Multiple testing

If you try \(N\) strategies, the expected *max* Sharpe under the null grows with \(N\). Track the **true number of trials** (including discarded ones). Clustering correlated variants → effective \(N_{\mathrm{eff}}\).

### 10.4 Walk-forward & purged CV

- **Walk-forward:** train on past window → test on next; roll.
- **Purged / embargoed CV** (López de Prado AFML themes): remove overlapping labels between train/test to avoid leakage from serial dependence.

### 10.5 Trust ladder for a probability estimate

1. Defined event + costs modeled  
2. Out-of-sample / walk-forward \(\hat{p}\)  
3. Calibration (ECE, reliability)  
4. DSR / PSR passes  
5. PBO of the *selection* process acceptable  
6. Live shadow / phantom agreement  

Fail any early rung → do not full-Kelly that \(\hat{p}\).

---

## 11. Cognitive Traps

From probabilistic-thinking / judgment literature (and trading practice):

| Trap | How it destroys \(p\) | Antidote |
|------|----------------------|----------|
| **Overconfidence** | Too-narrow intervals; oversized Kelly | Track calibration; force wide Beta priors; fractional Kelly |
| **Narrative fallacy** | Story replaces base rate | Write \(p_0\) base rate *before* the story; score predictions |
| **Base-rate neglect** | Ignore that most signals fail | Explicit priors; PBO; shrinkage |
| **Recency / hot-hand** | Overweight last 3 trades | EWMA with floor; minimum \(n\) before adapting |
| **Confirmation** | Only remember wins | Log all proposals + phantoms; Brier on full set |
| **Binary thinking** | Yes/no instead of distributions | Always store \(\hat{p}\), not a boolean “good trade” |
| **Resulting** | Judge decision only by outcome | Score decision quality by EV/calibration *ex ante* |

**Philosophical stance:** move professionals from binary yes/no to **distributions over outcomes**, then to **utilities over distributions** (EV, growth, drawdown constraints).

---

## 12. Decision-Chain Blueprint

```
┌─────────────┐    ┌──────────────┐    ┌─────────────┐
│ 1. OBSERVE  │ →  │ 2. ESTIMATE  │ →  │ 3. SIZE     │
│ ticks, feats│    │ p̂, regime π │    │ frac. Kelly │
│ proposals   │    │ calibrate    │    │ risk caps   │
└─────────────┘    └──────────────┘    └─────────────┘
                                              │
┌─────────────┐    ┌──────────────┐    ┌──────▼──────┐
│ 6. UPDATE   │ ←  │ 5. OUTCOME   │ ←  │ 4. SELECT   │
│ Beta/EWMA   │    │ real+phantom │    │ best-of-best│
│ Brier/Hedge │    │ TP/SL/time   │    │ + exceptional│
└─────────────┘    └──────────────┘    └─────────────┘
```

**Step details**

1. **Observe** — features, open risk, regime indicators, candidate signals.  
2. **Estimate \(p\)** — Bayes / EWMA / survive-logit / ensemble; calibrate.  
3. **Size** — fractional Kelly with shrinkage from ECE, \(N\), PBO.  
4. **Select best-of-best** — \(Q_i\), correlation penalty, softmax/bandit; exceptional switch if warranted.  
5. **Outcome** — realized PnL; resolve phantoms for skipped ideas (soft weight).  
6. **Update posterior** — Beta counts, edge_mult, expert weights, regime filter.

This is the universal loop. A scalp desk implements the same chain with short horizons and survive-to-TP events.

---

## 13. Worked Formulas & Examples

### 13.1 Even scalp: \(G=L=\$2\)

\[
p_{\mathrm{BE}} = \frac{2}{2+2} = 0.5
\]

| \(\hat{p}\) | EV | Binary Kelly \(f^*=2p-1\) | Half-Kelly |
|-------------|-----|---------------------------|------------|
| 0.50 | $0.00 | 0% | 0% |
| 0.55 | $0.20 | 10% | 5% |
| 0.60 | $0.40 | 20% | 10% |
| 0.70 | $0.80 | 40% | 20% |

If ECE is high or \(N=20\) only, do **not** use 20% bankroll — shrink \(k\).

### 13.2 Asymmetric payoff: \(G=\$3\), \(L=\$2\)

\[
p_{\mathrm{BE}} = \frac{2}{5} = 0.40
\]

At \(\hat{p}=0.50\): \(\mathrm{EV}=0.5\cdot3-0.5\cdot2=\$0.50\).

Kelly (stake as fraction with net odds \(b=G/L=1.5\)):

\[
f^* = \frac{p(b+1)-1}{b} = \frac{0.5\cdot 2.5 - 1}{1.5} = 0.167
\]

### 13.3 Bayesian update

Prior \(\mathrm{Beta}(10,10)\) ⇒ \(p_0=0.5\), \(n_0=20\).  
After 12 wins, 8 losses:

\[
\hat{p} = \frac{10+12}{20+20} = 0.55
\]

### 13.4 Best-of-best numeric sketch

Three signals, \(G=L=2\):

| i | \(\hat{p}\) | ECE | edge_mult | EV | \(Q\propto \mathrm{EV}(1-\mathrm{ECE})\mathrm{edge\_mult}\) |
|---|-------------|-----|-----------|-----|------|
| A | 0.58 | 0.05 | 1.00 | 0.32 | 0.304 |
| B | 0.62 | 0.12 | 0.90 | 0.48 | 0.380 |
| C | 0.70 | 0.25 | 0.70 | 0.80 | 0.420 |

Raw EV crowns C, but after calibration/trust, scores are closer; with \(\tau=0.1\) softmax still favors C, with \(\tau=0.3\) capital splits A/B/C. If C’s PBO family is high, demote C further.

### 13.5 Exceptional switch numeric gate (illustrative)

Switch if:

- challenger \(\hat{p}_{\mathrm{surv}}\ge 0.72\)
- \(\mathrm{EV}\ge \$0.50\)
- confidence \(\ge 0.85\)
- score edge \(\ge \Delta\)
- edge_mult \(\ge 0.85\)
- and open survive \(<0.42\) or open unrealized \(<0\)

Only then is “best” allowed to interrupt “good enough.”

---

## 14. Master Checklist

**Is this probability trustworthy enough to trade?**

- [ ] **Event defined** — TP-before-SL / horizon / costs explicit  
- [ ] **Aleatoric vs epistemic** — sized for noise; research plan for ignorance  
- [ ] **Base rate set** — prior \(p_0\) written before looking at this sample  
- [ ] **Sample size** — enough trades for the claimed precision (or tiny \(k\))  
- [ ] **Calibration** — ECE acceptable; reliability not wild  
- [ ] **Proper score** — rolling Brier/log-score competitive vs baseline  
- [ ] **OOS / walk-forward** — \(\hat{p}\) not only in-sample  
- [ ] **PBO / DSR** — selection not obviously overfit; Sharpe deflated  
- [ ] **Regime condition** — \(\hat{p}\) stated *conditional* on current regime belief  
- [ ] **Costs & capacity** — net \(G,L\); slippage stress-tested  
- [ ] **Correlation** — not stacking the same bet five ways  
- [ ] **Sizing** — fractional Kelly + shrinkage; hard loss caps  
- [ ] **Confidence ≠ probability** — no sizing on raw score alone  
- [ ] **Update path** — posterior / phantoms / Hedge update after outcome  
- [ ] **Kill criteria** — when ECE blows up or edge_mult collapses, stop  

If several boxes fail → paper-trade / shadow only. Best-of-best among *untrustworthy* probabilities is still noise.

---

## 15. Sources / Further Reading

Citations are by accurate titles/authors; synthesize — do not treat this as a substitute for the originals.

### Quantitative trading & probability selection

1. **Kelly, J. L. (1956).** “A New Interpretation of Information Rate.” *Bell System Technical Journal.* — Growth-optimal betting.  
2. **Thorp, E. O.** Fortune’s Formula / Kelly applications; **“Medium Term Simulations of The Full Kelly and Fractional Kelly Strategies”** (practical drawdown intuition).  
3. **Practical Implementation of the Kelly Criterion: Optimal Growth Rate, Number of Trades, and Rebalancing Frequency for Equity Portfolios** (Frontiers in Applied Mathematics and Statistics, 2020) — Monte Carlo, lookbacks, rebalancing.  
4. **Hsieh, Barmish, et al.** “Rebalancing Frequency Considerations for Kelly-Optimal Stock Portfolios…” (arXiv:1807.05265) — rebalancing ≠ always faster.  
5. **Poluri, N.** “How Many Trades Before You Trust Kelly? Fractional Kelly Sizing Under Parameter Uncertainty” (SSRN) — evidence score \(S=Nk^2\), shrinkage intuition.  
6. **Li, B. & Hoi, S. C. H.** “Online Portfolio Selection: A Survey.” *ACM Computing Surveys* (2014) — FtW, FtL, pattern matching, meta-learning taxonomy.  
7. **Glucksman & Lahanis.** “Online Quantitative Trading Strategies” (NYU Stern Glucksman / related report) — empirical comparison of FtW/FtL/pattern/meta ensembles.  
8. **Bailey, D. H.; Borwein, J. M.; López de Prado, M.; Zhu, Q. J.** “The Probability of Backtest Overfitting” (CSCV / PBO framework; see davidhbailey.com papers).  
9. **Bailey, D. H. & López de Prado, M.** “The Deflated Sharpe Ratio: Correcting for Selection Bias, Backtest Overfitting and Non-Normality” — DSR / multiple testing.  
10. **López de Prado, M.** *Advances in Financial Machine Learning* — purged CV, meta-labeling, combinatorial CV themes.  
11. **Vovk, V.** Aggregation Algorithm / universal portfolios lineage — exponential expert weighting.  
12. **Auer / Thompson sampling literature** — Bayesian bandits for exploration in strategy selection.  
13. **Nelson-style probabilistic quant framework (theme):** Kelly allocation + Bayesian updating of trade assumptions + regime-switching models as an integrated decision loop (synthesize from Kelly/Bayes/HMM practice).

### Philosophical / practical probability

14. **Chernoff, E. J. & Sriraman, B. (eds.).** *Probabilistic Thinking: Presenting Plural Perspectives.* Springer (2014; softcover reprint 2016) — math/philosophy, psychology, stochastics, education.  
15. **Probabilistic thinking for professionals under uncertainty (theme):** replace binary yes/no with distributions; calibrate beliefs; separate luck from skill.  
16. **Savchuk, V. (theme).** Making decisions under uncertainty — **aleatoric vs epistemic** uncertainty; quantitative + narrative decision value chain.

### Classical foundations

17. **Kolmogorov, A. N.** Foundations of probability.  
18. **Bayes / Laplace** — inverse probability; Beta-Binomial conjugacy.  
19. **Brier, G. W.** Verification of forecasts — Brier score.  
20. **Gneiting & Raftery** — proper scoring rules survey.  
21. **Cover / Ordentlich** — universal portfolios (link to online meta-strategies).  
22. **Hamilton** — regime-switching / HMM time series.  
23. **Uhlenbeck & Ornstein** — OU mean-reversion SDE.

### Companion in this repo

24. [`docs/TRADING_STRATEGIES_FULL_MATH.md`](./TRADING_STRATEGIES_FULL_MATH.md) — strategy encyclopedia, Kelly notes, ensemble/best-of-best pointers among named strategies.

---

## Out of Scope

- Market manipulation, spoofing, insider trading, unauthorized system access  
- Guaranteed-profit claims or “sure things”  
- Copying copyrighted monograph/PDF prose verbatim  
- Treating confidence scores as calibrated probabilities without evidence  

---

*End of reference. Use §8 + §14 as the operational core; use §10 before trusting any “best” \(\hat{p}\).*
