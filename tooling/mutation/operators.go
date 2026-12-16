package main

import (
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/token"
	"math/big"
	"os"
	"strconv"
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
	ops := map[token.Token]string{
		token.EQL: "!=", token.NEQ: "==", token.LAND: "||", token.LOR: "&&",
		token.LSS: "<=", token.LEQ: "<", token.GTR: ">=", token.GEQ: ">",
		token.ADD: "-", token.SUB: "+", token.MUL: "/", token.QUO: "*", token.REM: "*",
	}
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
				case *ast.BasicLit:
					switch x.Kind {
					case token.INT:
						value, _ := new(big.Int).SetString(x.Value, 0)
						add(x.Pos(), x.Value, value.Add(value, big.NewInt(1)).String())
					case token.FLOAT:
						if value, err := strconv.ParseFloat(x.Value, 64); err == nil {
							add(x.Pos(), x.Value, strconv.FormatFloat(value+1, 'f', -1, 64))
						}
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
