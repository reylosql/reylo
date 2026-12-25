with a as (select mark from marks union all select 'x') select mark from a
