select n from (select 1.00000000000000001 as n union all select 9007199254740993.0 union all select 2.0) where n in (1, 2, 9007199254740992)
