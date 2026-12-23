select coalesce(case when ok then jsonb_build_object('ok', id) end, jsonb_build_array(tag)) as doc from item
