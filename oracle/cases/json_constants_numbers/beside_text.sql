-- An oid is text inside JSON, and a real rounds a longer whole number, so neither takes a constant in.
select case when id = 1 then jsonb_build_object('v', id::oid) else jsonb_build_object('v', 0) end as o, case when id = 1 then jsonb_build_object('v', small) else jsonb_build_object('v', 16777217) end as r from fee
