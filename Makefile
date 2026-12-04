SQLRENDER ?= ../SqlRender

.PHONY: fixtures
fixtures:
	Rscript tools/record_sqlrender_fixtures.R $(SQLRENDER) fixtures/sqlrender
	python3 -I tools/record_sqlglot_vectors.py
