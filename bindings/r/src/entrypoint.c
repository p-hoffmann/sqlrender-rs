// Registers the routines of the Rust static library (extendr's R_init_SqlRenderRs_extendr).
// clang-format off
void R_init_SqlRenderRs_extendr(void *dll);

void R_init_SqlRenderRs(void *dll) {
    R_init_SqlRenderRs_extendr(dll);
}
