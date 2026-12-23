select coalesce((select json_arrayagg(n.note) from notes n where n.entry_id = e.id), (select json_arrayagg(n.id) from notes n where n.entry_id = e.id + 2), json_array()) as doc from entries e
