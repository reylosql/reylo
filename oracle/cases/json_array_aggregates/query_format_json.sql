select json_array(select i.doc::text from items i where i.doc is not null format json) as docs
