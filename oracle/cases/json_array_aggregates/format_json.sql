select json_arrayagg(i.doc::text format json) as docs from items i where i.doc is not null
