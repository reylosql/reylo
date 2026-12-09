select a from t where not (a = any(:xs::text[]))
