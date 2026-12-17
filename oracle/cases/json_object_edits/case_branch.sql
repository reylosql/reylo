select case when a.ok then to_jsonb(a) - 'ok' end as doc from amounts a
