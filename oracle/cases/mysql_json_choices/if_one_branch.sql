select if(id > 1, json_object('id', id, 'price', price), null) as doc, case when id > 2 then json_array(id) end as list from entries
