# ABOUTME: Throwaway spike: a C shim over sendspin-cpp's source role, callable from Rust.
# ABOUTME: Built only through scripts/sendspin-spike-build; the normal firmware never sees it.
idf_component_register(
    SRCS "sendspin_spike.cpp"
    INCLUDE_DIRS "include"
    PRIV_REQUIRES sendspin__sendspin-cpp
)
target_compile_features(${COMPONENT_LIB} PRIVATE cxx_std_20)
