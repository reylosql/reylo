-- A NULL a condition holds not to be one is in no row, and null in the type all the same.
select jsonb_agg(case kind when 'card' then null end) filter (where case kind when 'card' then null end is not null) as filtered, jsonb_agg(jsonb_build_object('a', null collate "C")) filter (where null collate "C" is not null) as collated from payment
