update tw set qty = 1 from (select id, qty from tw) s where s.id = tw.id returning s.qty + 0 as x, jsonb_build_object('s', s.qty) as doc
