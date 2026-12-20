with r as (select distinct amount from receipts) select amount from r where amount = abs(cast(1 as float))
