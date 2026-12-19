export function githubSshConfig(identityFile: string) {
  return `# dotfiles: github-ssh begin
Host github.com
  HostName github.com
  User git
  IdentityFile ${identityFile}
  IdentitiesOnly yes
  IdentityAgent none
  AddKeysToAgent no
# dotfiles: github-ssh end
`;
}
