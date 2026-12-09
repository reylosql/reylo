with w as (select coalesce(b, 0), count(*) from g group by rollup (coalesce)) select * from w
