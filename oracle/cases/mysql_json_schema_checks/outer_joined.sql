select d.doc, e.payload, coalesce(e.payload, d.doc) as either_one from docs d left join events e on e.id = d.id + 1
