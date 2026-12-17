select json_array(d.doc, (select json_arrayagg(e.payload) from events e)) as o from docs d
