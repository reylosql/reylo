select case when id > 0 then jsonb_build_object('k', name, 'k', name) else jsonb_build_object('j', id) end as v from t
