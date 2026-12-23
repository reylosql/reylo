select if(e.id > 1, (select json_object('n', n.note) from notes n where n.entry_id = e.id limit 1), json_object('id', e.id)) as doc from entries e
