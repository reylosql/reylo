select case when id > 1 then jsonb_build_object('k', name) else jsonb_build_object('j', name) end as j from users
