module.exports = {
  branches: ['main'],
  plugins: [
    '@semantic-release/commit-analyzer',
    '@semantic-release/release-notes-generator',
    ['@semantic-release/changelog', {
      changelogFile: 'CHANGELOG.md',
      changelogTitle: '# Changelog\n\nAll notable changes to this project will be documented in this file.\n'
    }],
    ['@semantic-release/exec', {
      prepareCmd: 'sed -i \"s/^version = \".*\"/version = \"${nextRelease.version}\"/\" Cargo.toml'
    }],
    ['@semantic-release/git', {
      assets: [
        'CHANGELOG.md',
        'Cargo.toml'
      ],
      message: 'chore(release): ${nextRelease.version} [skip ci]\n\n${nextRelease.notes}'
    }],
    ['@semantic-release/github', {
      assets: [
        { path: 'target/x86_64-unknown-linux-musl/release/prosafe_exporter', label: 'prosafe_exporter-linux-musl' },
        { path: 'target/x86_64-pc-windows-gnu/release/prosafe_exporter.exe', label: 'prosafe_exporter-windows' },
        { path: 'target/aarch64-apple-darwin/release/prosafe_exporter', label: 'prosafe_exporter-macos-arm64' }
      ]
    }]
  ],
  preset: 'conventionalcommits',
  commitAnalyzer: {
    preset: 'conventionalcommits'
  },
  releaseRules: [
    { type: 'feat', release: 'minor' },
    { type: 'fix', release: 'patch' },
    { type: 'perf', release: 'patch' },
    { type: 'refactor', release: 'patch' },
    { type: 'docs', release: 'patch' },
    { type: 'style', release: false },
    { type: 'chore', release: false },
    { type: 'test', release: false },
    { type: 'build', release: 'patch' },
    { type: 'ci', release: false }
  ]
};