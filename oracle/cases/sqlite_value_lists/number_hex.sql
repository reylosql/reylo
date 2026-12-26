select n from (select 0x1FFFFFFFF as n union all select 2) where n in (8589934591, 2)
