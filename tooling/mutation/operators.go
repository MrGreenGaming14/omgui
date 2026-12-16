package main

import (
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/token"
	"os"

	"github.com/avito-tech/go-mutesting/mutator"
	"github.com/avito-tech/go-mutesting/mutator/arithmetic"
	"github.com/avito-tech/go-mutesting/mutator/expression"
	"github.com/avito-tech/go-mutesting/mutator/numbers"
)

type edit struct {
	File                string
	Line, Start, End    int
	Scope, Limit        int
	Before, Replacement string
}

func main() {
	if err := os.Chdir(os.Args[1]); err != nil {
		panic(err)
	}
	ops := map[token.Token]string{token.EQL: "!=", token.NEQ: "==", token.LAND: "||", token.LOR: "&&"}
	binary := []mutator.Mutator{arithmetic.MutatorArithmeticBase, expression.MutatorComparison}
	set := token.NewFileSet()
	edits := []edit{}
	for _, file := range os.Args[2:] {
		source, err := parser.ParseFile(set, file, nil, 0)
		if err != nil {
			panic(err)
		}
		for _, decl := range source.Decls {
			add := func(pos token.Pos, before, replacement string) {
				p := set.PositionFor(pos, false)
				edits = append(edits, edit{file, p.Line, p.Offset, p.Offset + len(before),
					set.PositionFor(decl.Pos(), false).Offset, set.PositionFor(decl.End(), false).Offset, before, replacement})
			}
			ast.Inspect(decl, func(n ast.Node) bool {
				switch x := n.(type) {
				case *ast.BinaryExpr:
					before := x.Op.String()
					if replacement, ok := ops[x.Op]; ok {
						add(x.OpPos, before, replacement)
					}
					for _, op := range binary {
						for _, m := range op(nil, nil, x) {
							m.Change()
							add(x.OpPos, before, x.Op.String())
							m.Reset()
						}
					}
				case *ast.BasicLit:
					for _, m := range numbers.MutatorNumbersIncrementer(nil, nil, x) {
						before := x.Value
						m.Change()
						add(x.Pos(), before, x.Value)
						m.Reset()
					}
				case *ast.UnaryExpr:
					if x.Op == token.NOT {
						add(x.OpPos, "!", "")
					}
				case *ast.Ident:
					if x.Name == "true" || x.Name == "false" {
						add(x.Pos(), x.Name, "!"+x.Name)
					}
				}
				return true
			})
		}
	}
	if err := json.NewEncoder(os.Stdout).Encode(edits); err != nil {
		panic(err)
	}
}
