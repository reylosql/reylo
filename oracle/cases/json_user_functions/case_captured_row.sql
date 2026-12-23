select case when u.id > 1 then to_jsonb(u) else jsonb_build_array(u.id) end as j from users u
