import type {ReactNode} from 'react'
import {Dialog,Modal,ModalOverlay} from 'react-aria-components'

export default function TranscriptDialog({children,onClose}:{children:ReactNode;onClose:()=>void}){
  return <ModalOverlay className="modal-backdrop desktop-app-modal" isOpen isDismissable onOpenChange={open=>{if(!open)onClose()}}>
    <Modal className="transcript-modal"><Dialog aria-label="Transcripción">{children}</Dialog></Modal>
  </ModalOverlay>
}
