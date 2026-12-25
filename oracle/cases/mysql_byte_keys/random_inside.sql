select ip from sessions where sealed = aes_encrypt(:value, random_bytes(1))
