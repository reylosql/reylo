with added as (insert into events (id, kind, at) values (:id, 'opened', now()) returning id, kind) select row_to_json(a) as event, to_json(a) as again from added a
