select json_object('whole', whole, 'part', part, 'note', note) as doc, json_group_array(whole) over () as wholes from amounts
