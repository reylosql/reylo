select id from t where :v::numeric is null or (d >= :v and cast(s as numeric) <= :v)
