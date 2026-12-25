with p as (select status from payments union all select 'none') select status from p where status = :s
