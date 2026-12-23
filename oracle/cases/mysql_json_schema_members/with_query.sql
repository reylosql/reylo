with tickets as (select id, extra as doc from tickets) select doc->'$.kind' as kind from tickets
