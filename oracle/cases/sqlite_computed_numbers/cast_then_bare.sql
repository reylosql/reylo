select id, :least::numeric as least from t where cast(d as numeric) >= :least
