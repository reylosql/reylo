package checks

import "regexp"

var reyloUUIDForm = regexp.MustCompile("^(?i:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})$")

// reyloIsUUID says whether text is a UUID.
func reyloIsUUID(text string) bool { return reyloUUIDForm.MatchString(text) }
