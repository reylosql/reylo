with kept as (insert into orders (details) select :details where jsonb_typeof(:details) = 'object' and :details ? 'status' returning id) insert into plain (details) values (:details)
