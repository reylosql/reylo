select case when id % 2 = 0 then jsonb_build_object('id', id, 'ok', ok) else jsonb_build_object('tag', tag, 'note', note) end as doc from item
