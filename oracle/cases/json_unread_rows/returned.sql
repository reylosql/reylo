with added as (insert into events (id, kind, at) values (:id, 'opened', now()) returning id, kind, at, note) select to_jsonb(a) as event from added a
