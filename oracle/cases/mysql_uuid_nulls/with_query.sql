with w as (select bin_to_uuid(id) as id from sessions limit 5) select id from w
