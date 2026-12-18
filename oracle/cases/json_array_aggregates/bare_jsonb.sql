select json_arrayagg(i.note order by i.id returning jsonb) as notes from items i
