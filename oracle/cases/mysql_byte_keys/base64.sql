select ip from sessions where token = from_base64(cast(:token as char))
