select (select case when n.id > 1 then json_object('note', n.note) else json_array(n.id) end from notes n where n.entry_id = e.id limit 1) as doc from entries e
