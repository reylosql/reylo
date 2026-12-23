select case i.tag when 'a' then jsonb_build_object('a', i.id) when 'b' then jsonb_build_array(i.id, i.note) else to_jsonb(i) end as doc from item i
