select coalesce(:v, 1.5) as amount from t where :v::numeric > 0
