// Build-time GitHub release lookup for AndroidForge.
// Fetches the latest release at build time; all exports fall back gracefully
// to unversioned "latest" URLs / empty strings if the API is unreachable.

const REPO = 'JuggyBob/AndroidForge';
const FALLBACK_SETUP_URL =
  'https://github.com/JuggyBob/AndroidForge/releases/latest/download/androidforge-windows-x86_64-setup.exe';
const FALLBACK_RELEASE_URL = 'https://github.com/JuggyBob/AndroidForge/releases/latest';

let releaseTag = '';
let setupUrl = FALLBACK_SETUP_URL;

try {
  const token = process.env.GITHUB_TOKEN;
  const res = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, {
    headers: {
      Accept: 'application/vnd.github+json',
      'User-Agent': 'androidforge-site-build',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    signal: AbortSignal.timeout(8000),
  });
  if (res.ok) {
    const data: any = await res.json();
    if (typeof data?.tag_name === 'string') releaseTag = data.tag_name;
    const assets: any[] = Array.isArray(data?.assets) ? data.assets : [];
    const setupAsset =
      assets.find((a) => typeof a?.name === 'string' && a.name.endsWith('-setup.exe') && typeof a?.browser_download_url === 'string') ||
      assets.find((a) => typeof a?.name === 'string' && a.name.endsWith('.exe') && typeof a?.browser_download_url === 'string');
    if (setupAsset) setupUrl = setupAsset.browser_download_url;
  }
} catch {
  // Network / timeout / parse failure: keep fallbacks above.
}

export const releaseVersion = releaseTag.startsWith('v') ? releaseTag.slice(1) : releaseTag;
export const releaseUrl = releaseTag
  ? `https://github.com/${REPO}/releases/tag/${releaseTag}`
  : FALLBACK_RELEASE_URL;
export { releaseTag, setupUrl };
