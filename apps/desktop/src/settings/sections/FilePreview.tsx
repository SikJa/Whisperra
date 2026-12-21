import {useRef,useState} from 'react'
import {FileAudio,FileVideo,Upload, X} from 'lucide-react'
import ChoiceMenu from '../../shared/ui/ChoiceMenu'

export default function FilePreview({convert}:{convert:boolean}){
  const input=useRef<HTMLInputElement>(null)
  const [file,setFile]=useState<File>()
  const [format,setFormat]=useState('mp3')
  const [error,setError]=useState('')
  function select(files:FileList|null){
    if(!files?.length)return
    if(files.length!==1||!(/^(audio|video)\//.test(files[0].type)||/\.(mkv|flac|m4a|opus|ogg|webm)$/i.test(files[0].name))){
      setError('Elegí un solo archivo de audio o video.')
      return
    }
    setError('')
    setFile(files[0])
  }
  return <div className="q-file" onDragOver={e=>e.preventDefault()} onDrop={e=>{e.preventDefault();select(e.dataTransfer.files)}}>
    <input hidden type="file" aria-label="Seleccionar archivo" ref={input} accept="audio/*,video/*,.mkv,.opus" onChange={e=>{select(e.target.files);e.target.value=''}}/>
    {file?(file.type.startsWith('video')?<FileVideo/>:<FileAudio/>):<Upload/>}
    <strong>{file?.name??'Arrastrá un audio o video'}</strong>
    <span>{file?(file.size/1048576).toFixed(2)+' MB':'MP3, WAV, M4A, MP4, MOV y otros formatos'}</span>
    <div>
      <button onClick={()=>input.current?.click()}>{file?'Cambiar archivo':'Elegir archivo'}</button>
      {file&&<button aria-label="Quitar archivo" onClick={()=>{setFile(undefined);setError('')}}><X size={15}/></button>}
      {convert&&<ChoiceMenu id="output-format" label="Formato de salida" value={format} options={['mp3','wav','flac','ogg','m4a'].map(value=>({value,label:value.toUpperCase()}))} onChange={setFormat}/>}
    </div>
    {error&&<small role="alert">{error}</small>}
    {file&&<small>Vista previa local. El procesamiento requiere la aplicación de escritorio.</small>}
  </div>
}
