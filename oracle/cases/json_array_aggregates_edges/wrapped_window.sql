select json_object('ids': json_arrayagg(id) over ()) as doc from items
