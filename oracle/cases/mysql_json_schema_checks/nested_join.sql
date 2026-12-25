select d.doc, e.payload, d.doc->>'$.kind' as kind from docs d left join (events e join other o on o.id = e.id) on e.id = d.id
