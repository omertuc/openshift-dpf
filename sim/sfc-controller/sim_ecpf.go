// Compiled into cmd/sfc-controller only for the simulator image.
package main

import (
	"fmt"
	"net"

	dpuservicev1 "github.com/nvidia/doca-platform/api/dpuservice/v1alpha1"
	"github.com/nvidia/doca-platform/pkg/ecpf"
)

var _ ecpf.ECPFManager = simECPFManager{}

type simECPFManager struct {
	checkLink func(string) error
}

func newSimECPFManager() (ecpf.ECPFManager, error) {
	// The DaemonSet uses host networking, so these are the simulator's real
	// veths. Resolve at reconcile time in case dpusim is still creating them.
	return simECPFManager{checkLink: func(name string) error {
		_, err := net.InterfaceByName(name)
		return err
	}}, nil
}

func (m simECPFManager) representor(selector *dpuservicev1.NICSelectorSpec, name string) (string, error) {
	if selector != nil && (selector.Type != dpuservicev1.NICSelectorTypeDPU || selector.GetControllerNumber() != 1) {
		return "", fmt.Errorf("simulated representors support only the external DPU controller (1)")
	}
	if err := m.checkLink("pf0hpf-w"); err != nil {
		return "", fmt.Errorf("simulated DPU wire is unavailable: %w", err)
	}
	if err := m.checkLink(name); err != nil {
		return "", fmt.Errorf("simulated representor %s is unavailable: %w", name, err)
	}
	return name, nil
}

func (m simECPFManager) GetRepresentorForPFServiceInterface(pf *dpuservicev1.PF) (string, error) {
	if pf.ID != 0 {
		return "", fmt.Errorf("no simulated host PF representor for PF %d", pf.ID)
	}
	// pf0hpf is a dummy netdev; rep0-0 is the OVS-facing end of the wire.
	return m.representor(pf.NICSelector, "rep0-0")
}

func (m simECPFManager) GetRepresentorForVFServiceInterface(vf *dpuservicev1.VF) (string, error) {
	if vf.PFID > 1 || (vf.PFID == 0 && vf.VFID == 0) {
		return "", fmt.Errorf("no simulated VF representor for PF %d VF %d", vf.PFID, vf.VFID)
	}
	return m.representor(vf.NICSelector, fmt.Sprintf("rep%d-%d", vf.PFID, vf.VFID))
}
