select t.doc->>'$.kind' as kind from (select id, extra as doc from tickets) t
