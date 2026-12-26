with gone as (delete from payments p using logs l where l.id = p.id and l.status = :s returning p.id), logs as (select id, status from payments) select id from gone
