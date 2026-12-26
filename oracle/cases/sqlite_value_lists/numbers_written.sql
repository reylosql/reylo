select n from (select -0 as n union all select 1) where n in (0, 1)
