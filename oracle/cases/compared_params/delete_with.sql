with gone as (delete from payments where status = :s returning id) select id from gone
