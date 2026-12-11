
# Appended by tools/hades/run.sh: test-dbms-platforms.R loops over these platforms in one
# test_that() and stops at the first it cannot reach; keep the two the workflow provides.
dbmsPlatforms <- intersect(dbmsPlatforms, c("postgresql", "sql server"))
