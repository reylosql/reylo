select id from t where cast(d as numeric) >= :least and (:least::numeric is null or id > 0)
