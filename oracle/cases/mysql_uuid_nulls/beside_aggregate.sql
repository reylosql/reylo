select bin_to_uuid(any_value(id)) as id, count(*) as n from sessions where n > :n
