update kept set qty = null where id > 0 returning qty + 0 as x, jsonb_build_object('q', qty + 0, 'qty', qty) as doc
