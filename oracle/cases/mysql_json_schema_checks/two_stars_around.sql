select d.*, json_length(d.doc) as size, m.* from docs d join marks m on m.owner = d.id
