-- JSON's null is no SQL NULL, so coalesce keeps it, and its key is left out.
select jsonb_strip_nulls(jsonb_build_object('k', coalesce(to_jsonb(e), jsonb_build_object('a', 1)))) as doc from jsonb_array_elements('[null, 1]') e
