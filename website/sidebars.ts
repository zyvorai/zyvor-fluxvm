import type {SidebarsConfig} from '@docusaurus/plugin-content-docs';

// Curated, task-first navigation: Start -> Use -> Run it -> Maintain -> Solutions -> Reference.
// The spine is the "Start here" table in docs/index.md. A page that is not listed here still builds
// and can be linked, but does not appear in the sidebar. Internal notes (research, roadmaps, phase and
// set reports) live in docs/internal/ or are excluded in docusaurus.config.ts, and are not part of the site.
const sidebars: SidebarsConfig = {
  docsSidebar: [
    {
      type: 'category',
      label: 'Start',
      collapsed: false,
      items: [
        'index',
        'getting-started',
        'install',
        'install-macos',
        'tutorials/README',
        'glossary',
        'faq',
      ],
    },
    {
      type: 'category',
      label: 'Use',
      items: [
        'studio-guide',
        'ui',
        'operations',
        'vm-templates',
        'guest-images',
        'build-image-tutorials',
        'fork-and-restore',
        'qemu-egress',
        'network-policy',
        'agent-sessions-guide',
        'recipes',
        'use-cases',
      ],
    },
    {
      type: 'category',
      label: 'Run it',
      items: [
        'studio-access',
        'public-access',
        'auth-oidc-mtls',
        'doctor',
        'PRODUCTION',
        'host-hardening',
        'cluster-quickstart',
        'fleet-install',
        'linux-package',
      ],
    },
    {
      type: 'category',
      label: 'Maintain',
      items: [
        'upgrade',
        'uninstall',
        'backup-daemon',
        'troubleshooting',
        'support-bundle',
        'diagnostics-bundle',
        'backup-verify',
        'crash-recovery',
        'housekeeping',
      ],
    },
    {
      type: 'category',
      label: 'Solutions',
      items: [
        'integrations',
        'stack-guide',
        'kubernetes-operator',
        'kubernetes-on-mac',
        'kairon-on-kube',
        'secure-containers',
        'mcp',
        'github-actions-runners',
        'docker-engine',
        'DOCKER-API',
        'fleet-sdk',
        'cluster-guide',
        'mac-cloud',
      ],
    },
    {
      type: 'category',
      label: 'Cloud (design)',
      items: [
        'cloud/README',
        'cloud/running-on-clouds',
        'cloud/fluxvm-on-a-cloud-vm',
        'cloud/provisioning',
        'cloud/integrations',
        'cloud/identity-federation',
        'cloud/hosted-offering',
        'cloud/security-and-cost',
        'cloud/products/fluxvm',
        'cloud/products/kairon',
        'cloud/products/veyron',
        'cloud/products/kryton',
        'cloud/products/haven',
        'cloud/roadmap',
      ],
    },
    {
      type: 'category',
      label: 'Reference',
      items: [
        'cli-reference',
        'api',
        'proof-and-status',
        'architecture',
        'studio-coverage',
        'ecosystem',
        'macos',
        'network-fabric',
        'ebpf',
        'PRODUCT_OVERVIEW',
      ],
    },
  ],
};

export default sidebars;
