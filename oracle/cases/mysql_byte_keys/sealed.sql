select ip from sessions where sealed = aes_encrypt(:value, 'k')
