package ssh

import (
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"strconv"
	"strings"
	"testing"
)

func TestAgentOnlyAuthentication(t *testing.T) {
	banned := map[string]bool{
		"Password": true, "PasswordCallback": true,
		"KeyboardInteractive": true, "KeyboardInteractiveChallenge": true,
		"ParsePrivateKey": true, "ParsePrivateKeyWithPassphrase": true,
		"ParseRawPrivateKey": true, "ParseRawPrivateKeyWithPassphrase": true,
		"InsecureIgnoreHostKey": true,
	}
	entries, err := os.ReadDir(".")
	if err != nil {
		t.Fatal(err)
	}
	set := token.NewFileSet()
	for _, entry := range entries {
		name := entry.Name()
		if entry.IsDir() || !strings.HasSuffix(name, ".go") {
			continue
		}
		file, err := parser.ParseFile(set, name, nil, 0)
		if err != nil {
			t.Fatal(err)
		}
		imports := make(map[string]bool)
		for _, imported := range file.Imports {
			path, _ := strconv.Unquote(imported.Path.Value)
			if path != "golang.org/x/crypto/ssh" {
				continue
			}
			alias := "ssh"
			if imported.Name != nil {
				alias = imported.Name.Name
			}
			if alias == "." {
				t.Errorf("%s: SSH dot imports bypass the authentication audit", name)
			}
			imports[alias] = true
		}
		ast.Inspect(file, func(node ast.Node) bool {
			if selected, ok := node.(*ast.SelectorExpr); ok {
				if ident, ok := selected.X.(*ast.Ident); ok && imports[ident.Name] && banned[selected.Sel.Name] {
					t.Errorf("%s: forbidden SSH API %s", set.Position(selected.Pos()), selected.Sel.Name)
				}
			}
			return true
		})
	}
}
