select json_arrayagg(i.note) as notes, json_arrayagg(i.qty returning jsonb) as quantities from items i
