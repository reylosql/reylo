select ip from sessions where token = unhex(sha2(:token, 256))
