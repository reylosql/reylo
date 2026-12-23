select case when id = 1 then jsonb_build_object('s', '', 'l', jsonb_build_array('-')) else jsonb_build_object('s', tag, 'l', jsonb_build_array(tag)) end as doc from item
