package main

import (
	"fmt"
	"testing"

	dpuservicev1 "github.com/nvidia/doca-platform/api/dpuservice/v1alpha1"
)

func TestSimRepresentors(t *testing.T) {
	links := map[string]bool{"pf0hpf-w": true, "rep0-0": true, "rep1-2": true}
	m := simECPFManager{checkLink: func(name string) error {
		if !links[name] {
			return fmt.Errorf("missing %s", name)
		}
		return nil
	}}
	if name, err := m.GetRepresentorForPFServiceInterface(&dpuservicev1.PF{ID: 0}); name != "rep0-0" || err != nil {
		t.Fatalf("PF 0: got %q, %v", name, err)
	}
	if name, err := m.GetRepresentorForVFServiceInterface(&dpuservicev1.VF{PFID: 1, VFID: 2}); name != "rep1-2" || err != nil {
		t.Fatalf("PF 1 VF 2: got %q, %v", name, err)
	}
	if _, err := m.GetRepresentorForVFServiceInterface(&dpuservicev1.VF{PFID: 0, VFID: 0}); err == nil {
		t.Fatal("PF 0 VF 0 must not resolve to the host PF port")
	}
	if _, err := m.GetRepresentorForVFServiceInterface(&dpuservicev1.VF{PFID: 1, VFID: 3}); err == nil {
		t.Fatal("missing VF must not resolve")
	}
	delete(links, "pf0hpf-w")
	if _, err := m.GetRepresentorForPFServiceInterface(&dpuservicev1.PF{ID: 0}); err == nil {
		t.Fatal("missing simulator wire must not resolve")
	}
}
