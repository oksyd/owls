//! Ask the installed binary for candidates so completions match its platform and features.
//! Each shell passes only complete arguments and filters the current word itself.

pub(super) const SHELLS: &[&str] = &["bash", "elvish", "fish", "powershell", "zsh"];

pub(super) fn script(shell: &str) -> &'static str {
    match shell {
        "bash" => {
            r#"_owls() {
    local candidate prefix=${COMP_WORDS[COMP_CWORD]}
    COMPREPLY=()
    while IFS= read -r candidate; do
        if [[ $candidate == "$prefix"* ]]; then
            COMPREPLY+=("$candidate")
        fi
    done < <(command owls __complete "${COMP_WORDS[@]:1:COMP_CWORD-1}")
}
complete -o default -F _owls owls
"#
        }
        "elvish" => {
            r#"set edit:completion:arg-completer[owls] = {|@words|
    var previous = $words[1..-1]
    e:owls __complete $@previous
}
"#
        }
        "fish" => {
            r#"function __owls_complete
    set -l words (commandline -opc)
    set -e words[1]
    set -l candidates (command owls __complete $words)
    if set -q candidates[1]
        printf '%s\n' $candidates
    else
        __fish_complete_path (commandline -ct)
    end
end
complete -c owls -f -a '(__owls_complete)'
"#
        }
        "powershell" => {
            r#"Register-ArgumentCompleter -Native -CommandName owls -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $elements = $commandAst.CommandElements
    $previous = @(
        for ($i = 1; $i -lt $elements.Count; $i++) {
            $element = $elements[$i]
            if ($element.Extent.EndOffset -ge $cursorPosition) { break }
            if ($element -is [System.Management.Automation.Language.StringConstantExpressionAst]) {
                $element.Value
            } else {
                $element.Extent.Text
            }
        }
    )
    owls __complete @previous | Where-Object {
        $_.StartsWith($wordToComplete, [StringComparison]::OrdinalIgnoreCase)
    }
}
"#
        }
        "zsh" => {
            r#"#compdef owls
_owls() {
    local -a candidates
    candidates=(${(f)"$(command owls __complete "${(@)words[2,CURRENT-1]}")"})
    if (( $#candidates )); then
        compadd -- "${candidates[@]}"
    else
        _files
    fi
}
if [[ $funcstack[1] == _owls ]]; then
    _owls "$@"
else
    compdef _owls owls
fi
"#
        }
        _ => unreachable!("shell validated during parsing"),
    }
}
