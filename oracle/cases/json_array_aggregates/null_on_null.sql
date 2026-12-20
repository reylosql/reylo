select json_arrayagg(i.note order by i.id null on null) as notes, json_arrayagg(i.qty null on null returning jsonb) as quantities from items i
