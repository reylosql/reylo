select a from t where (a = any(:xs::text[])) is not false
