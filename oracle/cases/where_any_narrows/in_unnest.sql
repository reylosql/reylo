select a from t where a in (select unnest(:xs::text[]))
