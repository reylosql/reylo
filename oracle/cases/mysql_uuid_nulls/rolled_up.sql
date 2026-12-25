select bin_to_uuid(id) as id, count(*) as n from sessions group by id with rollup
