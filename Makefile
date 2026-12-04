SQLRENDER ?= ../SqlRender

.PHONY: fixtures
fixtures:
	Rscript tools/record_sqlrender_fixtures.R $(SQLRENDER) fixtures/sqlrender
	python3 -I tools/record_sqlglot_vectors.py

.PHONY: record-patterns
record-patterns:
	Rscript tools/record_pattern_corpus.R $(SQLRENDER) fixtures/sqlrender/patterns.json
