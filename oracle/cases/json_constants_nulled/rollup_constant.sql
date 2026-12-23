select jsonb_build_object('k', 'x'::text, 'n', count(*)) as doc, 'x'::text as k from payment group by rollup ('x'::text)
