# Applied by tools/hades/run.sh to the copy of tests/testthat/setup.R. Before the SQLite tests
# set up Eunomia, setup.R checks that GiBleed can be downloaded by fetching the whole 6.5 MB
# file with a 1 second timeout; when that times out, every Eunomia test is skipped. 120 seconds.
s/httr::timeout(1)/httr::timeout(120)/
