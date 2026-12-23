with c as (select id, doc -> 'pair' as p from docs) select c.p -> -1 as plast, c.p ->> 0 as pfirst, s.k from c, lateral (select d.doc['deep'][0][0]['k'] as k from docs d where d.id = c.id) s
