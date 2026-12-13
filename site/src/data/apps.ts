export interface ForgeApp {
  slug: string;
  name: string;
  tagline: string;
  description: string;
  repoUrl: string;
  accent: string;
  screenshots: string[];
  forgeUsage: string[];
}

export const apps: ForgeApp[] = [
  {
    slug: 'ironpulse',
    name: 'IronPulse',
    tagline: 'A local-first strength and calisthenics trainer for Android.',
    description: 'Plan and log training in one place: a 1,334-movement exercise library, reusable routines on a weekly schedule, a focused workout interface with warm-up sets, drop sets and supersets, RIR/RPE effort tracking, PDF/CSV/Excel export, and progress analytics. No account, no tracking, no server-side copy of your training data.',
    repoUrl: 'https://github.com/JuggyBob/IronPulse',
    accent: '#ff6a2b',
    screenshots: ['shot-home-dashboard.png', 'shot-plan-schedules.png', 'shot-workout-active.png'],
    forgeUsage: [
      'Example adapter and smoke fixture shipped in the AndroidForge repo',
      'Release-smoke conformance: launch, onboarding, hooks, Settings navigation',
      'Device verification on a POCO X4 GT via MCP + CLI, evidence kept per run',
    ],
  },
  {
    slug: 'calcsuite',
    name: 'Calculator Suite',
    tagline: '66 calculators in one Android app — keypad, calculus workbench, circuit editor, and an AI that reads a photograph of a problem.',
    description: 'One offline app bundling 66 registered tools across 9 categories: an everyday keypad, a full scientific calculator, an electrical circuit editor that solves the circuits you draw, and an AI problem solver that reads a photo of a math problem and works it out with the app\'s own engines — exact arithmetic where possible, working shown, zero telemetry.',
    repoUrl: 'https://github.com/JuggyBob/CalculatorSuiteAndroid',
    accent: '#8b7cf6',
    screenshots: ['shot-calculator.png', 'shot-scientific.png', 'shot-calculus.png'],
    forgeUsage: [
      'AndroidForge adapter, smoke fixture and release-smoke conformance flow',
      'Matrix and orchestrator device-test runs kept as artifacts',
      'Its agent filed twelve field issues against AndroidForge that shipped in 1.2.1',
    ],
  },
  {
    slug: 'somnia',
    name: 'Somnia',
    tagline: 'Android sound mixer for sleep, focus, and relaxation.',
    description: 'Locally synthesized color noises, nature soundscapes, cozy indoor and travel ambiences, meditative harmonics, stereo binaural beats, and audio files from your device — with mix presets, a sleep timer, Focus/Pomodoro mode, guided breathing, and local preset backup. Offline-first, no accounts, no analytics.',
    repoUrl: 'https://github.com/JuggyBob/Somnia',
    accent: '#5e8bff',
    screenshots: ['shot-mix.png', 'shot-add-sound.png', 'shot-binaural.png'],
    forgeUsage: ['Built and device-tested with AndroidForge'],
  },
  {
    slug: 'discount-hunter',
    name: 'Discount Hunter',
    tagline: 'Every game discount from Steam, GOG and Epic in one honest feed.',
    description: 'A native Android deal tracker that merges Steam, GOG and Epic discounts into a single daily feed: cross-store search deduplicated per game, a wishlist with background price alerts, rich detail pages with hero art, trailers, system requirements and a where-to-buy comparison, plus price history. No account, no API keys, everything cached on-device.',
    repoUrl: 'https://github.com/JuggyBob/DiscountHunterAndroid',
    accent: '#3ecf6e',
    screenshots: ['shot-deals-feed.png', 'shot-detail-page.png', 'shot-search.png'],
    forgeUsage: [
      'Example adapter with a check-deals broadcast hook verified by file-state change',
      'Release-smoke conformance: launch, alerts settings, permission and hook flows',
      'Packaged case study in the AndroidForge repo with install + conformance evidence',
    ],
  },
  {
    slug: 'voltlab',
    name: 'VoltLab',
    tagline: 'Native Android electronics laboratory, circuit simulator and learning studio.',
    description: 'Design schematics on a touch CAD grid and solve them instantly with a native Modified Nodal Analysis engine, probe virtual benchtop instruments, and study through 50 guided lessons and 24 troubleshooting labs. 100% offline-ready, in Kotlin and Jetpack Compose.',
    repoUrl: 'https://github.com/JuggyBob/VoltLab',
    accent: '#ffc53d',
    screenshots: ['shot-workbench.png', 'shot-circuit-editor.png', 'shot-oscilloscope.png'],
    forgeUsage: ['Built and device-tested with AndroidForge'],
  },
];
