select bin_to_uuid(any_value(id), max(n)) as uuid from sessions where n > 100
