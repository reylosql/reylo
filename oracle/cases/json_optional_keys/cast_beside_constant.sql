-- A type with a cast of its own to JSON is written as the cast says beside a constant too.
select case when id = 1 then jsonb_build_object('feel', feel) else jsonb_build_object('feel', 'none') end as doc from mooded
