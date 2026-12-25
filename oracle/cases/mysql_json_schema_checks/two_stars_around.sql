select d.*, json_length(d.doc) as size, e.* from docs d join events e on e.id = d.id
