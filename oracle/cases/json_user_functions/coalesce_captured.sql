select coalesce(case when id > 1 then jsonb_build_object('k', name) end, jsonb_build_array(id)) as j from users
