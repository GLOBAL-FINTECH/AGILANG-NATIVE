#ifndef AGILANG_RUNTIME_H
#define AGILANG_RUNTIME_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#ifdef _WIN32
#define AGI_API __declspec(dllimport)
#else
#define AGI_API
#endif
#ifdef __cplusplus
extern "C" {
#endif

typedef uint64_t AgiHandle;
enum { AGI_OK = 0 };
typedef struct AgiBuffer { uint8_t* data; size_t len; size_t capacity; } AgiBuffer;

AGI_API uint32_t agi_runtime_abi_version(void);
AGI_API void agi_runtime_reset(void);
AGI_API uint32_t agi_runtime_last_error_code(void);
AGI_API uint32_t agi_runtime_last_error_json(AgiBuffer* out);
AGI_API void agi_buffer_free(AgiBuffer* buffer);
AGI_API AgiHandle agi_value_map(void);
AGI_API AgiHandle agi_value_int(int64_t value);
AGI_API uint32_t agi_map_insert(AgiHandle map, const uint8_t* key, size_t key_len, AgiHandle value, AgiHandle* out);
AGI_API uint32_t agi_value_to_json(AgiHandle value, AgiBuffer* out);
AGI_API uint32_t agi_handle_release(AgiHandle handle);
AGI_API size_t agi_runtime_live_handles(void);

AGI_API uint32_t agi_compute_capabilities_json(AgiBuffer* out);
AGI_API uint32_t agi_accelerator_capabilities_json(AgiBuffer* out);
// Dispatch policy: 0 = CPU, 1 = prefer GPU, 2 = require GPU, 3 = multi-GPU, 4 = NVIDIA multi-GPU.
AGI_API uint32_t agi_accelerator_matmul_f32(const float* left, size_t left_len, const float* right, size_t right_len, size_t m, size_t k, size_t n, uint32_t policy, float* out, size_t out_capacity);
// Device tensors: f32 buffers kept on the Vulkan GPU. Handles are > 0 and never reused.
// Matmul flags: bit 0 = A stored as [k,m], bit 1 = B stored as [n,k]. Offsets are in elements. Matmuls are queued; reads wait.
AGI_API uint32_t agi_gpu_tensor_new(size_t len, uint64_t* out_handle);
AGI_API uint32_t agi_gpu_tensor_write(uint64_t handle, size_t offset, const float* data, size_t len);
AGI_API uint32_t agi_gpu_tensor_read(uint64_t handle, size_t offset, size_t count, float* out, size_t out_capacity);
AGI_API uint32_t agi_gpu_tensor_matmul(uint64_t out, size_t out_offset, uint64_t a, size_t a_offset, uint64_t b, size_t b_offset, size_t m, size_t k, size_t n, uint32_t flags);
AGI_API uint32_t agi_gpu_tensor_release(uint64_t handle);
AGI_API uint64_t agi_gpu_tensor_count(void);
// Elementwise kernels on device tensors (queued like matmuls). AdamW: decoupled weight decay, step from 1.
AGI_API uint32_t agi_gpu_tensor_fill(uint64_t handle, size_t offset, size_t count, double value);
AGI_API uint32_t agi_gpu_tensor_axpy(uint64_t y, size_t y_offset, uint64_t x, size_t x_offset, size_t count, double alpha);
AGI_API uint32_t agi_gpu_tensor_adamw(uint64_t params, uint64_t grads, uint64_t m, uint64_t v, size_t offset, size_t count, uint64_t step, double lr, double beta1, double beta2, double eps, double weight_decay);
// Transformer block kernels on device tensors (op 1-15; see docs/VULKAN_GPU_BACKEND.md).
AGI_API uint32_t agi_gpu_tensor_kernel(uint32_t op, const uint64_t* handles, size_t handles_len, const double* args, size_t args_len);
AGI_API uint32_t agi_resource_capabilities_json(AgiBuffer* out);
AGI_API uint32_t agi_webrtc_capabilities_json(AgiBuffer* out);
AGI_API uint32_t agi_crypto_sha256(const uint8_t* data, size_t len, uint8_t* out, size_t out_len);
AGI_API uint32_t agi_crypto_hmac_sha256(const uint8_t* key, size_t key_len, const uint8_t* data, size_t data_len, uint8_t* out, size_t out_len);
AGI_API uint32_t agi_crypto_random(uint8_t* out, size_t len);
AGI_API uint32_t agi_crypto_constant_time_eq(const uint8_t* a, size_t a_len, const uint8_t* b, size_t b_len, bool* out);
AGI_API const char* agi_http_get_json(const char* url);
AGI_API const char* agi_http_get(const char* url);
AGI_API const char* agi_http_post(const char* url, const char* body);
AGI_API const char* agi_http_post_json(const char* url, const char* body);
AGI_API const char* agi_http_request_json(const char* request_json);

AGI_API uint32_t agi_tensor_create_f64(const size_t* shape, size_t rank, const double* data, size_t len, uint64_t* out);
AGI_API uint32_t agi_tensor_release(uint64_t handle);
AGI_API uint32_t agi_tensor_rank(uint64_t handle, size_t* out);
AGI_API uint32_t agi_tensor_len(uint64_t handle, size_t* out);
AGI_API uint32_t agi_tensor_shape(uint64_t handle, size_t* out, size_t capacity);
AGI_API uint32_t agi_tensor_read_f64(uint64_t handle, double* out, size_t capacity);
AGI_API uint32_t agi_tensor_add(uint64_t left, uint64_t right, uint64_t* out);
AGI_API uint32_t agi_tensor_sub(uint64_t left, uint64_t right, uint64_t* out);
AGI_API uint32_t agi_tensor_hadamard(uint64_t left, uint64_t right, uint64_t* out);
AGI_API uint32_t agi_tensor_matmul(uint64_t left, uint64_t right, uint64_t* out);
AGI_API uint32_t agi_tensor_scale(uint64_t handle, double factor, uint64_t* out);
AGI_API uint32_t agi_tensor_relu(uint64_t handle, uint64_t* out);
AGI_API uint32_t agi_tensor_softmax(uint64_t handle, uint64_t* out);
AGI_API uint32_t agi_tensor_mse(uint64_t left, uint64_t right, double* out);

AGI_API uint32_t agi_linear_model_create(size_t feature_count, uint64_t* out);
AGI_API uint32_t agi_model_release(uint64_t handle);
AGI_API uint32_t agi_linear_model_predict(uint64_t model, const double* features, size_t len, double* out);
AGI_API uint32_t agi_linear_model_train_batch(uint64_t model, uint64_t features, const double* targets, size_t target_len, double learning_rate, double* out_loss);

#ifdef __cplusplus
}
#endif
#endif
