insert into tw values (1, 'a', null, 1, '{x}') on conflict (id) do update set qty = null returning jsonb_build_object('qty', qty, 'q', qty + 0) as doc, qty + 0 as x
