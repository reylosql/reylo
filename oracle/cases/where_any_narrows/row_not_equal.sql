select a, b from t where (a, b) <> any (select 'z', 'z')
