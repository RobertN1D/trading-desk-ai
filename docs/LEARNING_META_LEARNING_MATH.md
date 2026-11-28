# Encyclopedia of Learning & Meta-Learning — Nature, Trading, and AI

**Scope:** Mathematical ideas, algorithms, and comparative frameworks for systems that *learn how to learn* — spanning biological meta-learning, non-stationary trading, and modern AI meta-learning.  
**Companion docs:** [Trading Strategies Full Math](./TRADING_STRATEGIES_FULL_MATH.md) · [Probabilities Best-of-Best](./PROBABILITIES_BEST_OF_BEST.md) (calibration, PBO, win-prob evaluation).  
**Disclaimer:** Markets are non-ergodic and non-stationary. Edges decay. No learning rule, meta-learner, or free-energy objective guarantees profit, survival, or positive EV. Validate online; model costs, capacity, and ruin.

---

## Table of Contents

1. [Comparative Framework (Nature × Trading × AI)](#1-comparative-framework-nature--trading--ai)
2. [Notation & Problem Setup](#2-notation--problem-setup)
3. [Nature of Learning in Nature (Biological Meta-Learning)](#3-nature-of-learning-in-nature-biological-meta-learning)
4. [Learning & Meta-Learning in Trading](#4-learning--meta-learning-in-trading)
5. [Supervised Learning (Enforced Labels)](#5-supervised-learning-enforced-labels)
6. [Reinforcement Learning (Unenforced Trial-and-Error)](#6-reinforcement-learning-unenforced-trial-and-error)
7. [Multiplicative Weights, Hedge, Experts](#7-multiplicative-weights-hedge-experts)
8. [Bayesian Updating & Adaptive Precision](#8-bayesian-updating--adaptive-precision)
9. [Exploration vs Exploitation](#9-exploration-vs-exploitation)
10. [Meta-Learning Formalisms (MAML, Meta-Gradients, η)](#10-meta-learning-formalisms-maml-meta-gradients-η)
11. [Regime Models & Change-Point Detection](#11-regime-models--change-point-detection)
12. [Free Energy & Active Inference](#12-free-energy--active-inference)
13. [Transfer & Multi-Task Learning](#13-transfer--multi-task-learning)
14. [Continual Learning & Memory Stacks](#14-continual-learning--memory-stacks)
15. [Evaluation Under Non-Stationarity](#15-evaluation-under-non-stationarity)
16. [Blueprint: The Learning Organism Pipeline](#16-blueprint-the-learning-organism-pipeline)
17. [Worked Mini-Examples](#17-worked-mini-examples)
18. [Core Mechanisms Summary](#18-core-mechanisms-summary)
19. [Sources](#19-sources)

---

## 1. Comparative Framework (Nature × Trading × AI)

| Dimension | Nature | Trading | AI / Meta-Learning |
|-----------|--------|---------|---------------------|
| **Goal** | Genetic survival & lineage fitness | EV, log-wealth, compounding under risk of ruin | Cumulative reward / minimized loss across tasks |
| **Enforcement** | Death, infertility, extinction | Drawdown, margin call, ruin | Negative gradients, regret, constraint penalties |
| **Primary ledger** | DNA (slow); synapses / epigenome (fast) | Strategy weights, risk budgets, priors | Parameters \(\theta\); hyperparameters \(\eta,\lambda\) |
| **Meta-learns** | Epigenetics + evolution of plasticity | Strategy reweight, regime switch, lookback / family | Outer loop over inner adaptation (MAML, meta-gradients) |
| **Unknown / risk** | Mutation rate; stress → risk aversion | Kelly fraction; stops; position caps | Exploration bonuses (UCB, entropy, Thompson) |
| **Timescale split** | Phylogenetic (generations) vs ontogenetic (lifetime) | Structural edge decay (months) vs tick adaptation (seconds) | Outer epochs vs inner few-shot steps |
| **Failure mode** | Extinction / maladaptive plasticity | Overfit history; chasing decayed edges | Catastrophic forgetting; meta-overfit to task distribution |
| **Success signal** | Inclusive fitness | Realized PnL / Sharpe / drawdown-adjusted growth | Validation reward / task generalization |
| **Information policy** | Forage stochastically when uncertain | Sample new symbols / sizes / phantoms when belief entropy high | ε-greedy, UCB, Thompson, intrinsic curiosity |

**One-line synthesis:** Nature, markets, and agents all maintain *two clocks* — a slow prior (species / strategy family / meta-parameters) and a fast adapter (phenotype / cell weights / inner SGD) — and they raise plasticity when surprise is high and lower it when the world is predictable.

---

## 2. Notation & Problem Setup

### 2.1 Symbols

| Symbol | Meaning |
|--------|---------|
| \(t\) | Discrete time (tick, bar, or trade) |
| \(s_t \in \mathcal{S}\) | State (features, book, inventory, regime belief) |
| \(a_t \in \mathcal{A}\) | Action (side, size, hold, cancel) |
| \(o_t\) | Observation (POMDP); often \(o_t \neq s_t\) |
| \(r_t\) | Reward (PnL, log-wealth increment, Sharpe proxy) |
| \(\pi(a\|s)\) | Policy |
| \(V^\pi(s), Q^\pi(s,a), A^\pi(s,a)\) | Value, action-value, advantage |
| \(\theta\) | Learnable parameters (model / policy) |
| \(\eta, \alpha\) | Learning rate(s); meta-parameters |
| \(w_{i,t}\) | Expert / strategy / cell weight |
| \(p_t\) | Predicted win probability or directional belief |
| \(z_t \in \{1,\ldots,K\}\) | Latent regime |
| \(\ell_t\) | Instantaneous loss |
| \(\mathcal{R}_T\) | Cumulative regret to best comparator |
| \(\tau\) | Effective lookback / EWMA horizon |
| \(\kappa\) | Precision (inverse variance) of belief |
| \(W_t\) | Wealth; \(g_t=\ln(W_t/W_{t-1})\) growth |

### 2.2 Non-stationary MDP / POMDP sketch for markets

A **Markov Decision Process** is \((\mathcal{S},\mathcal{A},P,R,\gamma)\):

\[
s_{t+1}\sim P(\cdot\mid s_t,a_t),\qquad
r_t\sim R(\cdot\mid s_t,a_t),\qquad
J(\pi)=\mathbb{E}_\pi\Bigl[\sum_{t=0}^\infty\gamma^t r_t\Bigr].
\]

Markets violate stationarity: \(P_t,R_t\) drift. A useful model is a **regime-switching MDP**:

\[
z_{t+1}\sim T(z_t),\qquad
s_{t+1}\sim P_{z_{t+1}}(\cdot\mid s_t,a_t),\qquad
r_t\sim R_{z_t}(\cdot\mid s_t,a_t).
\]

A **POMDP** adds partial observability: beliefs \(b_t(s)=\Pr(s_t=s\mid o_{1:t},a_{1:t-1})\). In practice the desk state is already a belief summary (EWMA volatilities, order-flow imbalance, phantom what-ifs, cell scores).

**Non-ergodicity (conceptual):** time-average growth of a single path can diverge from ensemble expectation. Kelly / log-wealth criteria address this; see §6.2 and the position-sizing sections of [Trading Strategies Full Math](./TRADING_STRATEGIES_FULL_MATH.md).

### 2.3 What “knowing how to learn” means

A system *knows how to learn* if it maintains:

1. An **inner learner** updating \(\theta\) from recent outcomes.
2. An **outer / meta learner** updating \(\eta\), lookback \(\tau\), exploration rate, or algorithm family from meta-regret (adaptation quality).
3. A **memory stack** separating slow priors (phylogenetic) from fast weights (ontogenetic) so plasticity does not erase structure.

---

## 3. Nature of Learning in Nature (Biological Meta-Learning)

### 3.1 Phylogenetic learning — DNA as a long-term probabilistic ledger

Natural selection updates the distribution of genotypes \(g\) with fitness \(f(g)\). **Replicator dynamics** (continuous-time evolutionary game theory):

\[
\dot x_i = x_i\bigl(f_i(\mathbf{x})-\bar f(\mathbf{x})\bigr),\qquad
\bar f=\sum_j x_j f_j,
\]

where \(x_i\) is the population share of type \(i\). Discrete **fitness-proportional selection** (genetic-algorithm analogy):

\[
\Pr(\text{select }i)=\frac{f_i}{\sum_j f_j},\qquad
x_i'=\frac{x_i f_i}{\sum_j x_j f_j}.
\]

Failures are deleted (extinction / low reproduction); survival traits are reinforced. Mutation injects exploration:

\[
x' = Mx'',\qquad M_{ij}=\text{mutation kernel}.
\]

**Trading analogy:** strategy-family weights updated by realized growth; mutation ≈ small random perturbations to hyperparameters or new expert seeds.

### 3.2 Ontogenetic learning — plasticity within a lifetime

Within one organism: neuroplasticity and epigenetics learn environmental regularities. A simple **Hebbian / error-driven** sketch:

\[
\Delta w_{ij}=\eta\, x_i\, \delta_j,
\]

where \(\delta_j\) is a prediction error. Stress / cortisol modulates baseline arousal and **learning rate**:

\[
\eta_t=\eta_0\cdot\sigma\bigl(\beta(\text{surprise}_t-\text{threshold})\bigr),
\]

or more Bayesian: precision-weighted updates (§8). Fat-tailed, high-risk environments favor higher vigilance and faster short-horizon adaptation (raise \(\eta\), shorten \(\tau\)); stable environments favor exploitation (lower \(\eta\), longer \(\tau\)).

| Environment | Phenotypic response | Math knob |
|-------------|---------------------|-----------|
| Low risk, regular | Habituation; exploit | Small \(\eta\), large \(\tau\) |
| High risk, fat tails | Hypervigilance; faster plasticity | Large \(\eta\), small \(\tau\), heavier tails in loss |
| Novel habitat | Explore then consolidate | High exploration → anneal |

### 3.3 Exploration vs exploitation in foraging

Stochastic foraging discovers food patches; deterministic paths exploit once maps are reliable. Bandit formulation of forage (§9): each patch \(i\) has unknown mean reward \(\mu_i\); agent balances sampling vs harvesting.

**Nature ↔ AI:** mutation / play ≈ exploration bonus; canalized development ≈ exploitation once posterior concentrates.

---

## 4. Learning & Meta-Learning in Trading

### 4.1 Markets as adversarial, non-ergodic learners’ graveyards

- Edges **decay** when widely learned (adversarial / reflexive feedback).
- Historical labels are **fragile**: tomorrow’s conditional distribution \(\neq\) yesterday’s.
- Path dependence and ruin make ensemble EV a poor sole objective; use growth / drawdown-aware rewards.

### 4.2 Supervised (“enforced”) vs reinforcement (“unenforced”)

| Mode | Signal | Strength | Fragility |
|------|--------|----------|-----------|
| **Supervised** | Labeled buy/sell / next-return | Dense gradients; easy offline | Labels assume a frozen mapping; regime shift breaks IID |
| **Reinforcement** | Realized PnL / log-wealth / risk-adjusted | Aligns with what you actually care about | Sparse, delayed, high variance; exploration costly |

Hybrid practice: supervised pretrain on features → RL / online experts fine-tune for EV under costs.

### 4.3 Regime-switching meta-learning

Detect mean-reversion (MR) vs trend regimes \(z_t\); then change:

- learning rate \(\eta(z)\),
- lookback \(\tau(z)\),
- algorithm family (e.g. fade vs follow; Hedge vs Follow-the-Loser).

Conceptually aligns with desk ideas (without being desk-only): **cell weights**, **EWMA** horizons, **phantoms / what-if** rollouts, **edge multipliers**, **exceptional switches** when meta-evidence for a regime jump spikes.

### 4.4 Bayesian belief on direction / edge

Prior \(p_0=\Pr(\text{up})\). After observing evidence \(e_t\) (tick, volume, flow):

\[
\operatorname{logit}p_t=\operatorname{logit}p_{t-1}+\lambda_t\cdot s(e_t),
\]

where \(s(e_t)\) is a score and \(\lambda_t\) is a learned weight of new information (precision / learning rate). Meta-learning = learning \(\lambda_t\) and when to reset the prior.

---

## 5. Supervised Learning (Enforced Labels)

### 5.1 Loss and online SGD

Dataset \((x_i,y_i)\). Empirical risk:

\[
\hat L(\theta)=\frac1n\sum_{i=1}^n \ell\bigl(f_\theta(x_i),y_i\bigr).
\]

Common losses: squared \(\ell=(ŷ-y)^2\); logistic \(\ell=\log(1+e^{-y\cdot\hat s})\); pinball for quantiles.

**Online SGD:**

\[
\theta_{t+1}=\theta_t-\eta_t\nabla_\theta\ell\bigl(f_{\theta_t}(x_t),y_t\bigr).
\]

Adaptive variants (Adam, RMSProp) replace \(\eta_t\) with per-coordinate scales — an *inner* meta-adaptivity of step size.

### 5.2 Why the IID assumption fails in markets

Standard PAC / SGD theory assumes i.i.d. samples from a fixed \(P\). Markets give:

- **Temporal dependence** (autocorrelation, volatility clustering),
- **Distribution shift** (\(P_t\neq P_{t+H}\)),
- **Selection bias** (you only observe fills you attempted),
- **Adversarial response** (your own and others’ learning changes \(P\)).

**Practical fixes:** online / continual evaluation; rolling windows; regime conditioning; importance weighting; never treat backtest accuracy as stationary win probability (see [Probabilities Best-of-Best](./PROBABILITIES_BEST_OF_BEST.md) on calibration and PBO).

---

## 6. Reinforcement Learning (Unenforced Trial-and-Error)

### 6.1 Policy, value, advantage

\[
V^\pi(s)=\mathbb{E}_\pi\Bigl[\sum_{k=0}^\infty\gamma^k r_{t+k}\Bigm|s_t=s\Bigr],
\]

\[
Q^\pi(s,a)=\mathbb{E}_\pi\Bigl[\sum_{k=0}^\infty\gamma^k r_{t+k}\Bigm|s_t=s,a_t=a\Bigr],
\]

\[
A^\pi(s,a)=Q^\pi(s,a)-V^\pi(s).
\]

Bellman optimality (tabular Q):

\[
Q^*(s,a)=\mathbb{E}\bigl[r+\gamma\max_{a'}Q^*(s',a')\bigr].
\]

### 6.2 Reward design for trading

| Reward \(r_t\) | Pros | Cons |
|----------------|------|------|
| Raw PnL | Direct | Scale-dependent; ignores ruin |
| Log-wealth \(\ln(1+f_t R_t)\) | Growth-optimal (Kelly family) | Needs careful leverage \(f_t\) |
| Sharpe-like \(\frac{\mu}{\sigma}\) on rolling window | Risk-aware | Non-Markov / path-dependent |
| Drawdown penalty \(r_t-\lambda\cdot\mathrm{DD}_t\) | Ruin-aware | Hyperparameter \(\lambda\) |
| Utility \(u(\Delta W)\) with concave \(u\) | Risk aversion | Specifying \(u\) |

**Kelly fraction** (binary edge sketch): if win prob \(p\), net odds \(b\),

\[
f^*=\frac{bp-(1-p)}{b}=\frac{p(b+1)-1}{b}.
\]

Size with \(f\le f^*\) under uncertainty (fractional Kelly).

### 6.3 Policy gradient / actor-critic sketch

REINFORCE:

\[
\nabla_\theta J(\theta)=\mathbb{E}_{\pi_\theta}\bigl[A_t\,\nabla_\theta\log\pi_\theta(a_t\mid s_t)\bigr].
\]

Actor-critic: learn \(V_\phi\) (or \(Q\)) and update policy with advantage estimates \(\hat A_t\). PPO / TRPO clip or constrain KL so policy steps do not catastrophically forget — an engineering form of meta-stability.

---

## 7. Multiplicative Weights, Hedge, Experts

### 7.1 Hedge / multiplicative weights update (MWU)

Pool of \(N\) experts (strategies / cells). Losses \(\ell_{i,t}\in[0,1]\) (or bounded). Weights:

\[
w_{i,1}=1,\qquad
w_{i,t+1}=w_{i,t}\exp(-\eta\,\ell_{i,t}),\qquad
p_{i,t}=\frac{w_{i,t}}{\sum_j w_{j,t}}.
\]

Play mixture \(p_t\); incur \(\langle p_t,\ell_t\rangle\).

**Regret** vs best expert in hindsight:

\[
\mathcal{R}_T=\sum_{t=1}^T\langle p_t,\ell_t\rangle-\min_i\sum_{t=1}^T\ell_{i,t}.
\]

With \(\eta\sim\sqrt{(\ln N)/T}\), Hedge achieves (order)

\[
\mathcal{R}_T=O\bigl(\sqrt{T\ln N}\bigr)
\]

(Freund & Schapire; roots in Littlestone & Warmuth Weighted Majority).

### 7.2 Follow-the-Winner vs Follow-the-Loser

| Rule | Update spirit | Typical market use |
|------|---------------|--------------------|
| **Follow-the-Winner (FTW)** | Upweight recent winners | Trend / momentum ensembles |
| **Follow-the-Loser (FTL / mean-reversion experts)** | Upweight losers / fade winners | Relative-value / MR books |
| **Hedge** | Softmax of cumulative −loss | Robust online allocation |

Universal portfolios / Cover-type ideas sit near FTW with wealth-proportional rebalancing.

### 7.3 Desk mapping (conceptual)

Cell or strategy weights \(w_i\) updated by realized loss / phantom PnL; **edge multipliers** rescale effective \(\eta\) or payoff; exceptional switches reset or freeze subsets when regime evidence spikes — still an experts game with a meta-controller.

---

## 8. Bayesian Updating & Adaptive Precision

### 8.1 Bayes rule

\[
p(\theta\mid D)=\frac{p(D\mid\theta)\,p(\theta)}{p(D)}.
\]

**Conjugate example (Bernoulli–Beta):** prior \(\mathrm{Beta}(\alpha,\beta)\); after \(s\) successes and \(f\) failures:

\[
\alpha'=\alpha+s,\quad\beta'=\beta+f,\qquad
\hat p=\frac{\alpha'}{\alpha'+\beta'}.
\]

**Gaussian–Gaussian:** prior \(m_0,\kappa_0\); observation \(x\) with precision \(\kappa_x\):

\[
\kappa_1=\kappa_0+\kappa_x,\qquad
m_1=\frac{\kappa_0 m_0+\kappa_x x}{\kappa_1}.
\]

### 8.2 Learning rate as function of uncertainty

Identify step size with relative precision:

\[
\eta_t=\frac{\kappa_{\text{new},t}}{\kappa_{\text{prior},t}+\kappa_{\text{new},t}}.
\]

When the world is surprising (model residual large), inflate \(\kappa_{\text{new}}\) or deflate \(\kappa_{\text{prior}}\) (volatility of volatility / regime jump). This is the Bayesian version of **stress-tuned plasticity**.

### 8.3 Online Bayesian logistic sketch for direction

\[
p_t=\sigma(w_t^\top x_t),\qquad
w_{t+1}=w_t+\eta_t\,(y_t-p_t)\,x_t,
\]

with \(\eta_t\) annealed by predictive variance or EWMA of \(|y_t-p_t|\).

---

## 9. Exploration vs Exploitation

### 9.1 ε-greedy

With probability \(\varepsilon\) pick uniform random action; else \(\arg\max_a Q(s,a)\). Anneal \(\varepsilon_t\downarrow\).

### 9.2 UCB (Upper Confidence Bound)

For arm \(i\) with mean \(\hat\mu_i\) after \(n_i\) plays:

\[
a_t=\arg\max_i\Bigl(\hat\mu_i+c\sqrt{\frac{\ln t}{n_i}}\Bigr).
\]

Optimism under uncertainty — mathematical cousin of exploratory foraging.

### 9.3 Thompson sampling

Maintain posterior \(p(\mu_i\mid\text{data})\); sample \(\tilde\mu_i\) and pick \(\arg\max_i\tilde\mu_i\). Naturally allocates more trials to uncertain high-upside arms.

### 9.4 Nature foraging analogy

| Forager behavior | Bandit / RL device |
|------------------|--------------------|
| Random walk when hungry / habitat novel | High \(\varepsilon\) / entropy bonus |
| Beeline to known rich patch | Greedy / low \(\varepsilon\) |
| Occasional scouting flights | UCB / Thompson probes |
| Stress-shortened scouting | Meta-schedule on \(\varepsilon(\text{surprise})\) |

In trading: scout new symbols, sizes, or phantom policies when belief entropy or meta-regret is high; exploit when posteriors concentrate and calibration is good.

---

## 10. Meta-Learning Formalisms (MAML, Meta-Gradients, η)

### 10.1 Learning to learn

Meta-objective: find initialization or hyperparameters so that **few inner steps** adapt well on a new task \(\mathcal{T}\).

### 10.2 MAML-style inner / outer loop (Finn, Abbeel, Levine)

Task \(\mathcal{T}_i\) with loss \(L_{\mathcal{T}_i}\). Inner adaptation:

\[
\theta_i'=\theta-\alpha\nabla_\theta L_{\mathcal{T}_i}(\theta).
\]

Outer meta-update:

\[
\theta\leftarrow\theta-\beta\nabla_\theta\sum_i L_{\mathcal{T}_i}(\theta_i').
\]

(The outer gradient differentiates through the inner update — a **meta-gradient**.)

**Trading tasks:** each \(\mathcal{T}_i\) can be a symbol, session, or regime window. Meta-learn an initialization that few online steps specialize without catastrophic forgetting.

### 10.3 Learning the learning rate

Treat \(\eta\) as a meta-parameter. Simple online heuristic (hypergradient):

\[
\eta_{t+1}=\bigl[\eta_t-\beta\,\partial_{\eta}L_{t+1}(\theta_t-\eta\nabla L_t)\bigr]_+.
\]

Or discrete search: grid / bandit over \(\eta\) with regret to best schedule.

**Goal:** adapt fast enough to track drift, slow enough to avoid wiping useful structure (**catastrophic forgetting**).

### 10.4 Nested clocks (nature ↔ AI ↔ desk)

| Clock | Nature | AI | Trading system |
|-------|--------|----|----------------|
| Inner | Synaptic update | SGD / RL step | Tick / trade weight update |
| Outer | Epigenetic / developmental plasticity schedule | MAML / meta-gradients | Update \(\eta,\tau\), regime family |
| Slowest | Evolution of genome | Architecture search | Strategy-family birth/death |

---

## 11. Regime Models & Change-Point Detection

### 11.1 Hidden Markov Model (HMM)

Latent regimes \(z_t\in\{1,\ldots,K\}\):

\[
\Pr(z_{t+1}\mid z_t)=T_{z_t,z_{t+1}},\qquad
o_t\sim P_{z_t}(\cdot).
\]

Forward–backward / Viterbi yields filtered beliefs \(\gamma_t(k)=\Pr(z_t=k\mid o_{1:t})\). Policy or expert mixture:

\[
p_t=\sum_k\gamma_t(k)\,p_t^{(k)}.
\]

### 11.2 Switching portfolios

Allocate wealth across regime-conditional portfolios \(w^{(k)}\):

\[
w_t=\sum_k\gamma_t(k)\,w^{(k)},
\]

or hard-switch when \(\max_k\gamma_t(k)>\delta\).

### 11.3 Change-point detection (sketch)

CUSUM on residuals \(e_t=o_t-\hat o_t\):

\[
S_t=\max\bigl(0,S_{t-1}+e_t-\nu\bigr),\qquad
\text{alarm if }S_t>h.
\]

Bayesian online change-point (BOCPD): maintain run-length posterior; reset sufficient statistics when run length collapses to 0. On alarm: raise \(\eta\), shorten \(\tau\), boost exploration — **exceptional switch**.

---

## 12. Free Energy & Active Inference

### 12.1 Surprise and variational free energy

Under generative model \(P(o,s)\), surprise is \(-\ln P(o)\). Exact posterior is intractable; introduce variational density \(Q(s)\). **Variational free energy**:

\[
F[Q]=\mathbb{E}_{Q(s)}\bigl[\ln Q(s)-\ln P(o,s)\bigr]
=\underbrace{D_{\mathrm{KL}}\bigl(Q(s)\,\|\,P(s)\bigr)}_{\text{complexity}}
-\underbrace{\mathbb{E}_{Q(s)}[\ln P(o\mid s)]}_{\text{accuracy}}.
\]

Equivalently \(F[Q]=D_{\mathrm{KL}}(Q\|P(\cdot\mid o))-\ln P(o)\ge -\ln P(o)\). Minimizing \(F\) tightens a bound on surprise and drives \(Q\) toward the posterior.

*(Sketch only — do not overclaim biological identity; Friston’s Free Energy Principle / active inference uses this family of objectives as a normative account.)*

### 12.2 Active inference: change world or change mind

Agents minimize free energy by:

1. **Perception** — update \(Q\) (internal model) to match observations;
2. **Action** — select policies that minimize *expected* free energy, making future observations match preferred / predicted outcomes.

Expected free energy of a policy \(\pi\) (schematic):

\[
G(\pi)\approx
\underbrace{\mathbb{E}_{Q(o,s\mid\pi)}[\ln Q(s\mid\pi)-\ln P(s\mid o)]}_{\text{epistemic / information gain}}
+\underbrace{\mathbb{E}_{Q(o\mid\pi)}[-\ln P(o)]}_{\text{pragmatic / prefer preferred observations}}.
\]

### 12.3 Trading reading

| Active inference piece | Trading counterpart |
|------------------------|---------------------|
| Generative model \(P\) | Market / microstructure model |
| \(Q\) beliefs | Posterior on direction, vol, regime |
| Minimize surprise | Recalibrate when residuals blow up |
| Epistemic action | Probe size / phantom what-ifs / explore symbol |
| Pragmatic action | Trade to preferred wealth / risk states |
| Preferred observations | Stay above drawdown floor; hit target growth |

---

## 13. Transfer & Multi-Task Learning

### 13.1 Shared structure across domains

Learn shared feature extractor \(\phi_\psi(x)\) plus task heads \(h^{(k)}\):

\[
\hat y^{(k)}=h^{(k)}(\phi_\psi(x)).
\]

Transfer equities → crypto, or FX session A → session B, by freezing \(\phi\) and fine-tuning heads (or light full fine-tune with small \(\eta\)).

### 13.2 Domain adaptation

Correct shift between source \(P_S\) and target \(P_T\): importance weights \(w(x)=P_T(x)/P_S(x)\); adversarial alignment of feature distributions; fine-tune on small target labeled / RL data.

### 13.3 What to transfer in trading

| Transferable | Fragile / don’t blindly transfer |
|--------------|----------------------------------|
| Risk math, Kelly logic, vol scaling | Absolute thresholds in price ticks |
| Pattern *types* (MR vs trend detectors) | Symbol-specific microstructure quirks |
| Calibration pipelines | Stale win-rate estimates |
| Meta-schedules for \(\eta(\text{surprise})\) | Exact expert weights from another decade |

Nature analogy: forests → new habitat — transfer “how to forage” and predator priors; relearn local map quickly (few-shot MAML-like adaptation).

---

## 14. Continual Learning & Memory Stacks

### 14.1 Catastrophic forgetting

Sequential training on task \(A\) then \(B\) can destroy performance on \(A\). Markets are continual: every regime is a new task overlapping the last.

### 14.2 Elastic Weight Consolidation (EWC)

Protect parameters important to past tasks:

\[
L(\theta)=L_B(\theta)+\frac\lambda2\sum_i F_i(\theta_i-\theta^*_{A,i})^2,
\]

where \(F_i\) is a Fisher-information diagonal at solution \(\theta^*_A\).

### 14.3 Replay

Store buffer of past episodes (or phantoms); interleave replay with new data — biological hippocampal replay analogy.

### 14.4 Phylogenetic vs ontogenetic memory for a trading brain

| Stack | Contents | Update rate | Protect with |
|-------|----------|-------------|--------------|
| **Phylogenetic** | Strategy families, risk axioms, feature schemas, meta-\(\eta\) priors | Slow (weeks–months) | EWC / hard constraints / human gates |
| **Ontogenetic** | Symbol weights, EWMA states, session specialists | Fast (ticks–days) | Replay + regime reset |
| **Episodic buffer** | Notable shocks, exceptional switches, ruin near-misses | Event-driven | Priority replay |

---

## 15. Evaluation Under Non-Stationarity

### 15.1 Online cumulative reward / growth

\[
G_T=\sum_{t=1}^T r_t,\qquad
L_T=\sum_{t=1}^T\ln(1+f_t R_t),\qquad
\mathrm{MaxDD}_T=\max_{u\le v\le T}\frac{W_u-W_v}{W_u}.
\]

Prefer **walk-forward / combinatorial purged CV** over single in-sample fits.

### 15.2 Calibration of predicted win probability

If model emits \(p_t=\widehat{\Pr}(y_t=1)\), check reliability:

\[
\text{for bin }b:\quad \bar p_b\approx \bar y_b.
\]

Brier score: \(\frac1T\sum_t(p_t-y_t)^2\). See [Probabilities Best-of-Best](./PROBABILITIES_BEST_OF_BEST.md).

### 15.3 Regret vs best expert in hindsight

Track \(\mathcal{R}_T\) (§7). Sublinear regret ⇒ average performance → best constant expert — *still* not a profit guarantee under costs and non-stationarity.

### 15.4 PBO / overfitting caution

Probability of backtest overfitting (PBO) and multiple-testing inflate apparent edges. Meta-learners can meta-overfit the task distribution. Prefer:

- fewer degrees of freedom in the outer loop,
- held-out eras and symbols,
- deflated Sharpe / haircuts,
- live paper / phantom shadow books before capital.

---

## 16. Blueprint: The Learning Organism Pipeline

Implementable loop for a trading desk (any venue / stack).

```
┌─────────────────────────────────────────────────────────────┐
│ 0. PHYLOGENETIC PRIOR                                        │
│    strategy families, risk axioms, feature schema, η₀, τ₀    │
└────────────────────────────┬────────────────────────────────┘
                             ▼
┌─────────────────────────────────────────────────────────────┐
│ 1. OBSERVE  o_t  (book, trades, inventory, costs)            │
│ 2. BELIEF   update regime γ_t, precision κ_t, features x_t   │
│ 3. PREDICT  p_t = σ(w_tᵀ x_t) or mixture ∑_k γ_t(k) p_t^(k) │
│ 4. EXPLORE  ε_t / UCB / Thompson on actions & phantoms       │
│ 5. ACT/SIZE a_t, f_t = clip(Kelly(p_t), f_max(κ_t))          │
│ 6. OUTCOME  r_t, y_t, costs; write episodic buffer           │
│ 7. INNER UPDATE  Hedge / SGD / actor-critic on θ, w          │
│ 8. META UPDATE   η, τ, ε, family switch via regret / CUSUM   │
│ 9. TRANSFER      share φ across symbols; fine-tune heads     │
│10. CONSOLIDATE   EWC / replay so slow stack doesn’t forget   │
└─────────────────────────────────────────────────────────────┘
```

### Pseudocode

```text
init phylogenetic prior Θ_slow, η, τ, ε, experts {i}, buffer B
for t = 1, 2, ... do
  o_t ← observe()
  γ_t, κ_t ← filter_regime_and_precision(o_t; τ)
  x_t ← features(o_t, γ_t)
  p_t ← predict(θ, x_t, γ_t)                  # win / direction belief
  a_t ← explore_exploit(Q or experts, ε_t, κ_t) # may include phantoms
  f_t ← size(p_t, κ_t, Kelly, risk_caps)
  execute(a_t, f_t)
  r_t, y_t ← outcome()
  B ← B ∪ {(x_t, a_t, r_t, y_t, γ_t)}
  θ, w ← inner_update(θ, w, loss_or_reward; η)  # Hedge / SGD / PG
  if change_point(o_t) or meta_regret_high:
      η, τ, ε ← stress_schedule(↑η, ↓τ, ↑ε)     # exceptional switch
      maybe_switch_family(γ_t)
  else:
      η, τ, ε ← anneal_toward(η₀, τ₀, ε₀)
  every M steps:
      Θ_slow ← meta_update(Θ_slow, B)           # MAML / hypergrad / EWC
      transfer_finetune(shared φ → other symbols)
```

### Design rules

1. **Never** let inner \(\eta\) erase phylogenetic constraints (max leverage, banned actions).
2. Meta-update on **adaptation quality** (regret, calibration drift), not only raw PnL.
3. Use phantoms / what-ifs as cheap epistemic actions (active inference exploration).
4. Cross-link sizing & strategy math to [Trading Strategies Full Math](./TRADING_STRATEGIES_FULL_MATH.md); probability hygiene to [Probabilities Best-of-Best](./PROBABILITIES_BEST_OF_BEST.md).

---

## 17. Worked Mini-Examples

### 17.1 Hedge with 3 experts (numbers)

Losses on \(T=3\) rounds for experts A,B,C (bounded \([0,1]\)); \(\eta=0.5\); \(w_0=(1,1,1)\).

| \(t\) | \(\ell_A,\ell_B,\ell_C\) | \(w\) after update (unnormalized) | \(p\) |
|-------|---------------------------|-----------------------------------|-------|
| 1 | (0.2, 0.8, 0.5) | \((e^{-0.1}, e^{-0.4}, e^{-0.25})\) ≈ (0.905, 0.670, 0.779) | ≈ (0.384, 0.285, 0.331) |
| 2 | (0.6, 0.1, 0.4) | ≈ (0.670, 0.637, 0.638) | ≈ (0.344, 0.328, 0.328) |
| 3 | (0.3, 0.3, 0.9) | ≈ (0.577, 0.549, 0.407) | ≈ (0.376, 0.358, 0.266) |

Mixture loss accumulates near the better experts; regret stays controlled vs best single expert as \(T\) grows when \(\eta\) is tuned as \(\sqrt{(\ln N)/T}\).

### 17.2 Beta–Bernoulli win-rate belief

Prior \(\mathrm{Beta}(2,2)\) ⇒ \(\hat p=0.5\). Observe wins/losses W,L,W,W:

\[
\alpha=2+3=5,\quad\beta=2+1=3,\qquad\hat p=\frac{5}{8}=0.625.
\]

Precision \(\alpha+\beta=8\) ⇒ smaller \(\eta\) for the next update than after one observation — **uncertainty-dependent learning rate**.

### 17.3 Stress-tuned \(\eta\) from surprise

Predictive residual \(e_t=|y_t-p_t|\). EWMA surprise \(S_t=(1-\lambda)S_{t-1}+\lambda e_t\). Set

\[
\eta_t=\eta_{\min}+(\eta_{\max}-\eta_{\min})\,\sigma\bigl(k(S_t-S_0)\bigr).
\]

Example: \(\eta_{\min}=10^{-4}\), \(\eta_{\max}=10^{-2}\), \(S_0=0.2\), \(S_t=0.45\), \(k=10\) ⇒ \(\sigma(2.5)\approx0.92\) ⇒ \(\eta_t\approx9.2\times10^{-3}\) (fast plasticity under stress).

### 17.4 Fractional Kelly with uncertain \(p\)

True edge uncertain; use posterior mean \(\hat p=0.55\), odds \(b=1\) (even money):

\[
f^*=2\hat p-1=0.10.
\]

Take half-Kelly \(f=0.05\). If precision low (\(\alpha+\beta\) small), shrink further: \(f\leftarrow f\cdot\frac{\alpha+\beta}{\alpha+\beta+n_0}\).

### 17.5 Tiny MAML intuition

Two tasks (symbols). Inner step \(\alpha=0.1\). Meta-init \(θ=0\). After one inner gradient on task 1, \(θ_1'=-0.1\,g_1\); outer loss on held-out batch from task 1 and 2 pulls \(θ\) toward inits that are **one step away** from both — fast adaptation without storing two full models.

---

## 18. Core Mechanisms Summary

| Mechanism | One-line math / rule | Implements “knows how to learn” by… |
|-----------|----------------------|-------------------------------------|
| Meta-gradients / HPO | Outer \(\nabla\) on \(\eta\) or init | Tuning *speed* of adaptation |
| Active inference | \(\min F\approx\) complexity − accuracy | Changing beliefs *or* actions to reduce surprise |
| Transfer | Shared \(\phi_\psi\) + fine-tune | Carrying structure across habitats / symbols |
| Hedge / experts | \(w\leftarrow w\,e^{-\eta\ell}\) | Online strategy selection with regret control |
| Bayesian precision | \(\eta\propto\kappa_{\text{new}}/(\kappa_{\text{prior}}+\kappa_{\text{new}})\) | Stress-aware plasticity |
| Regime / CPD | HMM + CUSUM | Switching algorithm family & clocks |
| Continual (EWC/replay) | Fisher penalty + buffer | Phylogenetic memory under ontogenetic flux |
| Exploration | UCB / Thompson / ε | Foraging when maps are wrong |

---

## 19. Sources

Synthesized references (consult originals; no verbatim dumps):

1. **Karl J. Friston** — Free Energy Principle / active inference; variational free energy as complexity − accuracy; process-theory treatments of perception and policy selection.
2. **Richard S. Sutton & Andrew G. Barto** — *Reinforcement Learning: An Introduction* — MDPs, policy gradients, actor–critic, exploration.
3. **Chelsea Finn, Pieter Abbeel, Sergey Levine** — *Model-Agnostic Meta-Learning for Fast Adaptation of Deep Networks*, ICML 2017 (PMLR 70:1126–1135); arXiv:1703.03400.
4. **Nick Littlestone & Manfred K. Warmuth** — *The Weighted Majority Algorithm*, Information and Computation 108:212–261, 1994 (FOCS 1989).
5. **Yoav Freund & Robert E. Schapire** — *A Decision-Theoretic Generalization of On-Line Learning and an Application to Boosting*, JCSS 55(1):119–139, 1997 (Hedge).
6. **Nicolo Cesa-Bianchi & Gábor Lugosi** — *Prediction, Learning, and Games* — experts, regret, multiplicative weights.
7. **John L. Kelly Jr.** — *A New Interpretation of Information Rate*, Bell System Technical Journal, 1956 — log-wealth / Kelly sizing.
8. **Martin A. Nowak / Hofbauer & Sigmund** — evolutionary dynamics; replicator equations.
9. **James D. Hamilton** — regime-switching time series; HMM-style Markov switching in econometrics.
10. **Ryan Adams & David MacKay** — Bayesian Online Changepoint Detection (BOCPD).
11. **Kirkpatrick et al.** — Elastic Weight Consolidation (continual learning), 2017.
12. **Thompson sampling / UCB** — classical multi-armed bandit literature (Thompson 1933; Auer et al. UCB).
13. Companion project docs: [TRADING_STRATEGIES_FULL_MATH.md](./TRADING_STRATEGIES_FULL_MATH.md), [PROBABILITIES_BEST_OF_BEST.md](./PROBABILITIES_BEST_OF_BEST.md).

---

*End of encyclopedia. Use as an implementation bible for systems that adapt *how* they adapt — under the standing disclaimer that non-stationary, adversarial markets offer no guarantees.*
